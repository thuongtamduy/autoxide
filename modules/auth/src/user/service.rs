//! Service của tài khoản người dùng: mọi logic về người dùng nằm ở đây. Handler REST,
//! lệnh CLI và tool MCP (ở các mục sau) chỉ gọi vào đây.

use autoxide_kernel::access::Realm;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::accounts::AccountLockOut;
use std::collections::HashMap;

use autoxide_kernel::db::{Expr, Queries as _, TenantKey, TenantTx, is_unique_violation};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::search::TextSearch;
use autoxide_kernel::unstable::tokens::OneTimeTokens;
use uuid::Uuid;

use super::entity::{self, UserRow};
use crate::api::{Accounts, NewAccount, User, Users};
use crate::events;
use crate::password::{self, Passwords, Verification};
use crate::session::SessionService;
use autoxide_kernel::event::{Actor, Change, Outbox};
use autoxide_kernel::tenancy::TenantContext;

mod admin;
mod create;
mod credentials;
mod delete;
pub(crate) mod labels;
pub(crate) use admin::{UserAdmin, end_user_not_found};
pub(crate) use credentials::wrong_password;
mod lock_out;
pub(crate) use create::PreparedUser;
pub(crate) use lock_out::{lock_row_in, revoke_pending_in};

/// Độ dài tối đa của tên hiển thị, theo ký tự.
const NAME_MAX_LENGTH: usize = 200;

/// Vì sao mật khẩu được ghi (xem [`UserService::write_password`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PasswordWrite {
    /// Người dùng tự đổi, hay hệ thống đặt.
    Change,
    /// Người dùng tự đổi và chọn thu hồi mọi thông tin đăng nhập khác: xoá thêm passkey, API key,
    /// liên kết đăng nhập ngoài, như `Recovery` (L-7).
    ChangeRevokingAll,
    /// Quản trị viên đặt mật khẩu đầu cho tài khoản chưa có.
    Initial,
    /// Lấy lại tài khoản bằng mail: xoá thêm passkey, API key, token đặt lại khác.
    Recovery,
}

/// Tài khoản của mật khẩu đang kiểm: chữ theo ngữ cảnh (email, tên) lấy từ đâu.
#[derive(Debug, Clone, Copy)]
pub(crate) enum PasswordOwner<'a> {
    /// Tài khoản có sẵn: đọc email, tên của nó.
    Account(Uuid),
    /// Tài khoản sắp tạo.
    New { email: &'a str, name: &'a str },
}

/// Dữ liệu để tạo một người dùng.
#[derive(Debug, Clone)]
pub(crate) struct NewUser {
    pub email: String,
    pub name: String,
    /// `None`: tài khoản chưa có mật khẩu (đặt sau, vd qua đường dẫn đặt lại mật khẩu).
    pub password: Option<String>,
}

/// Tên hiển thị cho tài khoản tạo không qua người dùng tự gõ (lời mời, đăng nhập OIDC): tên được đưa (`given`) nếu có
/// và không phải một địa chỉ email; không thì phần trước `@` của `email`. Tên hiển thị ai trong khách cũng thấy (không
/// che), nên không bao giờ được là email đầy đủ — email chỉ người có `auth.read_personal` thấy.
pub(crate) fn display_name(given: Option<&str>, email: &str) -> String {
    let given = given.map(str::trim).filter(|name| !name.is_empty() && !name.contains('@'));
    match given {
        Some(name) => name.to_owned(),
        None => email.split('@').next().unwrap_or_default().to_owned(),
    }
}

/// Thay đổi cho một người dùng; trường `None` giữ nguyên.
#[derive(Debug, Clone, Default)]
pub(crate) struct UserChanges {
    pub name: Option<String>,
    /// `true`: khoá; `false`: mở khoá.
    pub disabled: Option<bool>,
    /// Ngôn ngữ ưa thích: `Some(None)` bỏ đặt.
    pub locale: Option<Option<String>>,
    /// Múi giờ IANA ưa thích: `Some(None)` bỏ đặt.
    pub time_zone: Option<Option<String>>,
}

/// Lọc danh sách người dùng theo trạng thái.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UserStatus {
    Active,
    Disabled,
}

/// Một dòng của [`UserService::facts`]: ID, cờ có mật khẩu, cờ bật TOTP (`x` / `NULL`), lần đăng nhập cuối.
type FactsRow = (Uuid, Option<String>, Option<String>, Option<Timestamp>);

/// Tài khoản của chính người gọi, kèm dữ kiện `GET /me` cần (xem [`UserService::own_account`]).
#[derive(Debug, Clone)]
pub(crate) struct OwnAccount {
    pub user: User,
    pub has_password: bool,
    /// Có role bắt buộc MFA mà chưa bật MFA: quyền của các role đó đang bị giữ.
    pub mfa_pending: bool,
}

/// Dữ kiện của một tài khoản cho trang quản trị (không có trong `api::User`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct AccountFacts {
    pub has_password: bool,
    pub mfa_enabled: bool,
    pub last_sign_in_at: Option<Timestamp>,
}

// Service không giữ database: mỗi hàm nhận khách của request (`TenantContext`) và làm việc trên
// database của khách đó, chỉ với dòng của khách đó.
pub(crate) struct UserService {
    passwords: Passwords,
    outbox: Outbox,
    /// `auth.require_mfa` của khách: bắt mọi nhân sự bật MFA.
    mfa_policy: crate::mfa::MfaPolicy,
    shares: Option<std::sync::Arc<autoxide_kernel::unstable::access::Shares>>,
    /// Việc của module khác trong chính transaction khoá tài khoản (`privacy` vô hiệu đồng ý ghi tới lúc đó).
    lock_out: Option<autoxide_kernel::module::Later<dyn AccountLockOut>>,
}

impl UserService {
    pub(crate) fn new(passwords: Passwords, outbox: Outbox) -> Self {
        UserService {
            passwords,
            outbox,
            mfa_policy: Default::default(),
            shares: None,
            lock_out: None,
        }
    }

    /// Module `lock_out` làm phần của nó trong transaction khoá tài khoản (mặc định: không module nào).
    pub(crate) fn with_lock_out(
        mut self,
        lock_out: autoxide_kernel::module::Later<dyn AccountLockOut>,
    ) -> Self {
        self.lock_out = Some(lock_out);
        self
    }

    /// Đọc `auth.require_mfa` của khách qua `policy` (mặc định: luôn tắt).
    pub(crate) fn with_mfa_policy(mut self, policy: crate::mfa::MfaPolicy) -> Self {
        self.mfa_policy = policy;
        self
    }

    /// Chính sách MFA của khách (cho service mượn `UserService`: phiên, link đăng nhập).
    pub(crate) fn tenant_policy(&self) -> &crate::policy::TenantPolicy {
        self.passwords.policy()
    }

    pub(crate) fn mfa_policy(&self) -> &crate::mfa::MfaPolicy {
        &self.mfa_policy
    }

    /// Hộp thư event của module (cho service mượn `UserService`, vd tài khoản dịch vụ).
    pub(crate) fn outbox(&self) -> &Outbox {
        &self.outbox
    }

    /// Người dùng có ID `id` của khách `tenant`.
    pub(crate) async fn get(
        &self,
        tenant: &TenantContext,
        id: Uuid,
    ) -> Result<Option<User>, Error> {
        let row = tenant.db().read().find::<UserRow>().filter(UserRow::ID.eq(id)).one().await?;
        Ok(row.map(User::from))
    }

    /// Như [`get`](Self::get), đọc bản vừa commit: cho dữ liệu dẫn tới một lần ghi (mở phiên ngay sau khi tạo tài khoản).
    pub(crate) async fn get_latest(
        &self,
        tenant: &TenantContext,
        id: Uuid,
    ) -> Result<Option<User>, Error> {
        let read = tenant.db().read_latest();
        let row = read.find::<UserRow>().filter(UserRow::ID.eq(id)).one().await?;
        Ok(row.map(User::from))
    }

    /// Tạo người dùng. Email được chuẩn hoá (bỏ khoảng trắng hai đầu, chữ thường)
    /// và phải chưa ai dùng.
    pub(crate) async fn create(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        input: NewUser,
    ) -> Result<User, Error> {
        self.create_with_roles(tenant, actor, input, false).await
    }

    /// Như [`create`](Self::create); `admin` thì gán luôn role `admin` trong CÙNG
    /// transaction — không bao giờ có người dùng "admin dở dang" khi một bước hỏng.
    pub(crate) async fn create_with_roles(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        input: NewUser,
        admin: bool,
    ) -> Result<User, Error> {
        self.create_in(tenant, actor, input, admin, Realm::Staff).await
    }

    /// Tạo tài khoản người dùng cuối của khách `tenant`: không role, không permission.
    pub(crate) async fn create_end_user(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        input: NewUser,
    ) -> Result<User, Error> {
        self.create_in(tenant, actor, input, false, Realm::EndUser).await
    }

    /// Đổi tên và/hoặc khoá, mở khoá người dùng `id`. Khoá thì đăng xuất người đó ở
    /// mọi nơi; không khoá được admin cuối cùng còn hoạt động.
    /// `expected`: phiên bản (`updated_at`) người gọi đã đọc; khác thì lỗi 412.
    pub(crate) async fn update(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        id: Uuid,
        changes: UserChanges,
        expected: Option<Timestamp>,
    ) -> Result<User, Error> {
        let name = changes.name.as_ref().map(|name| name.trim().to_owned());
        let mut problems: Vec<FieldError> =
            name.as_deref().and_then(check_name).into_iter().collect();
        let locale = match &changes.locale {
            Some(Some(raw)) => match check_locale(raw) {
                Ok(locale) => Some(Some(locale)),
                Err(problem) => {
                    problems.push(problem);
                    None
                }
            },
            Some(None) => Some(None),
            None => None,
        };
        let time_zone = match &changes.time_zone {
            Some(Some(raw)) => match autoxide_kernel::time::TimeZone::get(raw.trim()) {
                Some(_) => Some(Some(raw.trim().to_owned())),
                None => {
                    problems.push(FieldError::new(
                        "time_zone",
                        "invalid",
                        "must be an IANA time zone name, e.g. `Asia/Ho_Chi_Minh` or `UTC`",
                    ));
                    None
                }
            },
            Some(None) => Some(None),
            None => None,
        };
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        let transaction = tenant.db().begin_write().await?;
        // Khoá dòng ngay khi đọc: `search_text` mới ghép tên mới với email của `before`; không khoá thì trên Postgres
        // một lần đổi email chạy song song bị ghi đè bằng email cũ trong `search_text`.
        let before = transaction
            .find::<UserRow>()
            .filter(UserRow::ID.eq(id))
            .for_update()
            .one()
            .await?
            .ok_or_else(|| user_not_found(id))?;
        if expected.is_some_and(|expected| expected != before.updated_at) {
            transaction.rollback().await?;
            return Err(autoxide_kernel::version::changed());
        }
        // Chỉ việc khoá mới có thể làm mất admin cuối. Khoá dòng người dùng TRƯỚC rồi mới khoá
        // các role toàn quyền (trong `count_active_admins`) — cùng thứ tự với
        // `RoleService::set_user_roles`, nên hai việc chạy cùng lúc trên Postgres chờ nhau thay
        // vì deadlock.
        let admins_before = if changes.disabled == Some(true) {
            lock_row(&transaction, id).await?;
            crate::role::count_active_admins(&transaction).await?
        } else {
            0
        };
        let now = Timestamp::now();
        let mut update = transaction.update::<UserRow>().set(UserRow::UPDATED_AT, now);
        if let Some(name) = name {
            update = update.set(UserRow::SEARCH_TEXT, search_text(&before.email, &name));
            update = update.set(UserRow::NAME_FOLDED, name_folded(&name));
            update = update.set(UserRow::NAME, name);
        }
        if let Some(locale) = locale {
            update = update.set(UserRow::LOCALE, locale);
        }
        if let Some(time_zone) = time_zone {
            update = update.set(UserRow::TIME_ZONE, time_zone);
        }
        match changes.disabled {
            // Đã khoá rồi thì giữ nguyên thời điểm khoá cũ.
            Some(true) => {
                update = update.set_expr(
                    UserRow::DISABLED_AT,
                    Expr::case_when(
                        UserRow::DISABLED_AT.is_null(),
                        Expr::value(Some(now)),
                        UserRow::DISABLED_AT.expr(),
                    ),
                );
            }
            Some(false) => {
                update = update.set(UserRow::DISABLED_AT, None);
            }
            None => {}
        }
        if let Some(expected) = expected {
            // Kiểm phiên bản ngay trong câu `UPDATE`: người khác vừa sửa thì 0 dòng.
            update = update.filter(UserRow::UPDATED_AT.eq(expected));
        }
        // Câu `UPDATE` này cũng khoá dòng người dùng tới hết transaction.
        let updated = update.filter(UserRow::ID.eq(id)).exec().await?;
        if updated == 0 {
            transaction.rollback().await?;
            return Err(match expected {
                Some(_) => autoxide_kernel::version::changed(),
                None => user_not_found(id),
            });
        }
        if changes.disabled == Some(true) {
            SessionService::revoke_user(&transaction, id).await?;
            self.end_temporary_access(&transaction, tenant, actor, id).await?;
            // Mọi thứ đang chờ (lượt chờ mã đã qua mật khẩu, link đăng nhập, token đặt lại…) cũng hết: mở khoá lại
            // không làm chúng dùng lại được.
            revoke_pending_in(&transaction, tenant, id).await?;
            revoke_durable_grants_in(&transaction, tenant, &self.outbox, actor, id, "disabled")
                .await?;
            // Tài khoản dịch vụ chỉ vào được bằng API key: khoá là thu hồi mọi key, trong cùng transaction (mở khoá lại
            // không làm key cũ sống lại).
            if before.kind == entity::SERVICE {
                crate::api_key::revoke_all_in(&transaction, tenant, &self.outbox, actor, id)
                    .await?;
            }
            if admins_before > 0 && crate::role::count_active_admins(&transaction).await? == 0 {
                transaction.rollback().await?;
                return Err(crate::role::last_admin());
            }
        }
        let row = transaction
            .find::<UserRow>()
            .filter(UserRow::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| user_not_found(id))?;
        let subject = events::user_subject(id);
        if before.kind == entity::SERVICE {
            let change =
                Change::updated(service_account_snapshot(&before), service_account_snapshot(&row));
            let event = events::ServiceAccountUpdated(change);
            self.outbox.record(&transaction, tenant, actor, subject, &event).await?;
        } else {
            let event = events::UserUpdated(Change::updated(snapshot(&before), snapshot(&row)));
            self.outbox.record(&transaction, tenant, actor, subject, &event).await?;
        }
        transaction.commit().await?;
        tracing::info!(user_id = %id, disabled = ?changes.disabled, "user changed");
        Ok(row.into())
    }

    /// Nhân sự có email `email` (so sánh sau khi chuẩn hoá).
    pub(crate) async fn find_by_email(
        &self,
        tenant: &TenantContext,
        email: &str,
    ) -> Result<Option<User>, Error> {
        self.find_by_email_in(tenant, Realm::Staff, email).await
    }

    /// Tài khoản `realm` có email `email` (cùng email có thể là nhân sự và người dùng cuối).
    pub(crate) async fn find_by_email_in(
        &self,
        tenant: &TenantContext,
        realm: Realm,
        email: &str,
    ) -> Result<Option<User>, Error> {
        let email = autoxide_kernel::unstable::email::normalize(email);
        // Email rỗng là của mọi tài khoản dịch vụ: không tra ra một người.
        if email.is_empty() {
            return Ok(None);
        }
        // Bản vừa commit: mọi bên gọi dựa vào kết quả để ghi hay gửi thư (liên kết đăng nhập ngoài, thư đặt lại mật khẩu,
        // đổi email) — bản sao trễ còn thấy địa chỉ cũ của người vừa đổi email thì tra nhầm người.
        let row = tenant
            .db()
            .read_latest()
            .find::<UserRow>()
            .filter(UserRow::REALM.eq(entity::realm_str(realm).to_owned()))
            .filter(UserRow::EMAIL.eq(email))
            .one()
            .await?;
        Ok(row.map(User::from))
    }

    /// Ghi nhận người dùng `id` đã xác minh `email`, trong `transaction` của bên gọi.
    /// `email` khác email hiện tại thì nó thay email hiện tại (đổi email). Trả email cũ.
    pub(crate) async fn apply_verified_email(
        &self,
        transaction: &TenantTx,
        id: Uuid,
        email: &str,
        at: Timestamp,
    ) -> Result<String, Error> {
        // Khoá dòng: `search_text` ghép email mới với tên đang có (đổi tên song song không bị mất).
        let row = transaction
            .find::<UserRow>()
            .filter(UserRow::ID.eq(id))
            .for_update()
            .one()
            .await?
            .ok_or_else(|| user_not_found(id))?;
        transaction
            .update::<UserRow>()
            .set(UserRow::EMAIL, email.to_owned())
            .set(UserRow::SEARCH_TEXT, search_text(email, &row.name))
            .set(UserRow::EMAIL_VERIFIED_AT, Some(at))
            .set(UserRow::UPDATED_AT, at)
            .filter(UserRow::ID.eq(id))
            .exec()
            .await
            .map_err(|error| {
                // Trong lúc chờ xác minh, người khác đã lấy email này.
                if is_unique_violation(&error) { email_taken(email) } else { error }
            })?;
        // Email đã xác minh: tài khoản không còn là đăng ký chờ xác minh.
        crate::pending_registration::clear_pending_in(transaction, id).await?;
        Ok(row.email)
    }

    /// Một trang người dùng, mới tạo trước (mặc định). `search`: chỉ những người có email hoặc tên chứa
    /// mọi từ gõ ở đầu một từ (không dấu, không phân biệt hoa thường), khớp tốt hơn trước.
    pub(crate) async fn list(
        &self,
        tenant: &TenantContext,
        search: Option<&str>,
        status: Option<UserStatus>,
        page: &PageRequest,
    ) -> Result<Page<User>, Error> {
        self.list_in(tenant, Realm::Staff, search, status, page).await
    }

    /// Như [`list`](Self::list), cho tài khoản `realm` (người dùng cuối: `GET /end-users`).
    pub(crate) async fn list_in(
        &self,
        tenant: &TenantContext,
        realm: Realm,
        search: Option<&str>,
        status: Option<UserStatus>,
        page: &PageRequest,
    ) -> Result<Page<User>, Error> {
        let read = tenant.db().read();
        // Tài khoản dịch vụ có danh sách riêng (`GET /service-accounts`): danh sách người dùng chỉ có người thật.
        let mut select = read
            .find::<UserRow>()
            .filter(UserRow::REALM.eq(entity::realm_str(realm).to_owned()))
            .filter(UserRow::KIND.eq(entity::PERSON.to_owned()));
        select = match status {
            Some(UserStatus::Active) => select.filter(UserRow::DISABLED_AT.is_null()),
            Some(UserStatus::Disabled) => select.filter(UserRow::DISABLED_AT.is_not_null()),
            None => select,
        };
        let page = USER_SEARCH.page(select, search, page).await?;
        Ok(page.map(User::from))
    }

    /// Những người `ids` (để hiện tên, email chủ của bản ghi) — một câu cho cả trang. Người đã
    /// bị xoá: vắng.
    pub(crate) async fn by_ids(
        &self,
        tenant: &TenantContext,
        ids: &[Uuid],
    ) -> Result<HashMap<Uuid, User>, Error> {
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        let rows = tenant
            .db()
            .read()
            .find::<UserRow>()
            .filter(UserRow::ID.is_in(ids.iter().copied()))
            .all()
            .await?;
        Ok(rows.into_iter().map(|row| (row.id, User::from(row))).collect())
    }

    /// Dữ kiện tài khoản của những người `ids` cho trang quản trị (có mật khẩu chưa, đã bật đăng
    /// nhập hai bước chưa, lần đăng nhập cuối) — hai câu truy vấn cho cả trang, không theo từng
    /// người (đề bài giao diện B1).
    /// Ngôn ngữ cho mail gửi chậm tới người dùng `id`: ngôn ngữ ưa thích nếu đã đặt, không thì
    /// `fallback` (ngôn ngữ của request gốc).
    pub(crate) async fn mail_language(
        &self,
        tenant: &TenantContext,
        id: Uuid,
        fallback: autoxide_kernel::i18n::Language,
    ) -> Result<autoxide_kernel::i18n::Language, Error> {
        let preferred = self.get(tenant, id).await?.and_then(|found| found.locale);
        Ok(preferred
            .as_deref()
            .and_then(autoxide_kernel::i18n::Language::from_tag)
            .unwrap_or(fallback))
    }

    /// Tài khoản `id` kèm dữ kiện cho chính chủ (`GET /me`, tool `whoami`) trong MỘT câu: có mật
    /// khẩu chưa, và có role bắt buộc MFA mà chưa bật MFA. Đường nóng:
    /// trước đây là bốn câu (dòng người dùng, `facts` hai câu, `mfa_pending`).
    pub(crate) async fn own_account(
        &self,
        tenant: &TenantContext,
        id: Uuid,
    ) -> Result<Option<OwnAccount>, Error> {
        let all_staff = self.mfa_policy.all_staff(tenant).await?;
        let read = tenant.db().read();
        let pending = Expr::case_when(
            crate::role::holds_mfa_role(&read, id, all_staff)
                .with(!crate::role::has_second_factor_condition(&read, id)),
            Expr::value(Some("x".to_owned())),
            Expr::value(None),
        );
        let found = read
            .find::<UserRow>()
            .filter(UserRow::ID.eq(id))
            .select((
                UserRow::EMAIL,
                UserRow::NAME,
                UserRow::DISABLED_AT,
                UserRow::EMAIL_VERIFIED_AT,
                UserRow::CREATED_AT,
                UserRow::UPDATED_AT,
                UserRow::REALM,
                UserRow::LOCALE,
                UserRow::TIME_ZONE,
                password_flag(),
                pending,
                UserRow::KIND,
            ))
            .all()
            .await?;
        let Some(row) = found.into_iter().next() else {
            return Ok(None);
        };
        let (
            email,
            name,
            disabled_at,
            email_verified_at,
            created_at,
            updated_at,
            realm,
            locale,
            time_zone,
            kind,
        ) = (row.0, row.1, row.2, row.3, row.4, row.5, row.6, row.7, row.8, row.11);
        let user = User {
            id,
            email,
            name,
            disabled_at,
            email_verified_at,
            created_at,
            updated_at,
            realm: entity::realm_of(&realm),
            locale,
            time_zone,
            service_account: kind == entity::SERVICE,
        };
        Ok(Some(OwnAccount { has_password: row.9.is_some(), mfa_pending: row.10.is_some(), user }))
    }

    pub(crate) async fn facts(
        &self,
        tenant: &TenantContext,
        ids: &[Uuid],
    ) -> Result<HashMap<Uuid, AccountFacts>, Error> {
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        use crate::mfa::entity::TotpRow;
        // Một câu cho cả trang: cờ MFA là câu con trong cột chọn, không phải câu thứ hai. Chỉ cần biết có hay
        // không: không đọc hash ra.
        let read = tenant.db().read();
        let confirmed = read
            .sub(TotpRow::USER_ID)
            .filter(TotpRow::USER_ID.is_in(ids.iter().copied()))
            .filter(TotpRow::CONFIRMED_AT.is_not_null());
        let mfa = Expr::case_when(
            UserRow::ID.in_sub(confirmed),
            Expr::value(Some("x".to_owned())),
            Expr::value(None),
        );
        let rows: Vec<FactsRow> = read
            .find::<UserRow>()
            .filter(UserRow::ID.is_in(ids.iter().copied()))
            .select((UserRow::ID, password_flag(), mfa, UserRow::LAST_SIGN_IN_AT))
            .all()
            .await?;
        Ok(rows
            .into_iter()
            .map(|(id, password, mfa, last_sign_in_at)| {
                let facts = AccountFacts {
                    has_password: password.is_some(),
                    mfa_enabled: mfa.is_some(),
                    last_sign_in_at,
                };
                (id, facts)
            })
            .collect())
    }
}

/// Thu hồi các uỷ quyền BỀN tài khoản `id` đã tạo — thứ có sức mạnh đo bằng quyền hiện tại (hay
/// sau này) của tài khoản: token SCIM nó tạo, và vai "người cấu hình" của nhà cung cấp đăng nhập ngoài
/// (tự liên kết). Gọi ở mọi đường khoá hết cửa vào (`lock_out_in`, nhận lại tài khoản chưa xác minh)
/// và khi khoá tài khoản — không thì mở khoá lại làm chúng sống lại.
///
/// Ghi thêm event `auth.access_revoked` (hợp đồng `autoxide_kernel::unstable::accounts::ACCESS_REVOKED`, lý do `reason`):
/// module khác dừng thứ tài khoản dựng để làm thay nó (luật tự động của `automations`) mà không đọc bảng của
/// `auth`.
pub(crate) async fn revoke_durable_grants_in(
    connection: &TenantTx,
    tenant: &TenantContext,
    outbox: &autoxide_kernel::event::Outbox,
    actor: Actor,
    id: Uuid,
    reason: &'static str,
) -> Result<(), Error> {
    crate::scim::revoke_created_by_in(connection, tenant, outbox, actor, id).await?;
    crate::oidc::provider::forget_configurer_in(connection, tenant, outbox, actor, id).await?;
    // Client MCP người dùng đã duyệt cũng làm thay họ.
    crate::oauth::revoke_user_grants_in(connection, tenant, outbox, actor, id).await?;
    let event = events::AccessRevoked {
        after: events::RevokedAccess { user_id: id, reason: reason.to_owned() },
    };
    outbox.record(connection, tenant, actor, events::user_subject(id), &event).await
}

#[autoxide_kernel::async_trait]
impl Accounts for UserService {
    async fn create(&self, tenant: &TenantContext, account: NewAccount) -> Result<User, Error> {
        let input =
            NewUser { email: account.email, name: account.name, password: account.password };
        // Chỉ lệnh CLI dùng trait này: người vận hành máy chủ, tức "hệ thống".
        self.create_with_roles(tenant, Actor::system(), input, account.admin).await
    }
}

#[autoxide_kernel::async_trait]
impl Users for UserService {
    // Bản vừa commit (`read_latest`): module khác dùng kết quả để quyết định (gửi thư / SMS ngay lúc này, kiểm tài khoản
    // còn hoạt động); bản sao trễ thì tài khoản vừa khoá hay vừa xoá vẫn nhận.
    async fn find(&self, tenant: &TenantContext, id: Uuid) -> Result<Option<User>, Error> {
        let row =
            tenant.db().read_latest().find::<UserRow>().filter(UserRow::ID.eq(id)).one().await?;
        Ok(row.map(User::from))
    }
}

#[autoxide_kernel::async_trait]
impl crate::api::TenantAdmins for UserService {
    // Bản vừa commit: danh sách quyết định ai nhận thông báo của nền tảng (người vừa mất role admin thì không).
    async fn admins(&self, tenant: &TenantContext) -> Result<Vec<User>, Error> {
        let read = tenant.db().read_latest();
        let ids = crate::role::active_admin_ids(&read).await?;
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let rows = read.find::<UserRow>().filter(UserRow::ID.is_in(ids)).all().await?;
        let mut users: Vec<User> = rows.into_iter().map(User::from).collect();
        users.sort_unstable_by_key(|user| user.id);
        Ok(users)
    }
}

/// Ảnh chụp những gì audit cần biết về một người dùng (không có hash mật khẩu).
fn snapshot(row: &UserRow) -> events::UserSnapshot {
    events::UserSnapshot {
        email: row.email.clone(),
        name: row.name.clone(),
        disabled_at: row.disabled_at,
        locale: Some(row.locale.clone()),
        time_zone: Some(row.time_zone.clone()),
    }
}

/// Ảnh chụp một tài khoản dịch vụ cho audit (không có email: nó không có).
pub(crate) fn service_account_snapshot(row: &UserRow) -> events::ServiceAccountSnapshot {
    events::ServiceAccountSnapshot { name: row.name.clone(), disabled_at: row.disabled_at }
}

/// Ngôn ngữ ưa thích: mã BCP 47 mà máy chủ có bản dịch (`en`, `vi`), dạng chuẩn.
fn check_locale(raw: &str) -> Result<String, FieldError> {
    autoxide_kernel::i18n::canonical_locale(raw.trim())
        .and_then(|locale| autoxide_kernel::i18n::Language::from_tag(&locale))
        .map(|language| language.tag().to_owned())
        .ok_or_else(|| FieldError::new("locale", "invalid", "must be `en` or `vi`"))
}

/// Email và tên ở dạng tìm theo từ (`search::word_key`: viết thường, bỏ dấu, tách từ), lưu ở
/// `auth_user.search_text`, có chỉ mục "chứa" của kernel: "dat" tìm ra "Đạt".
pub(crate) fn search_text(email: &str, name: &str) -> String {
    autoxide_kernel::search::word_key(&format!("{email} {name}"))
}

/// Tên ở dạng so khi tìm theo tên (`search::fold`: viết thường, bỏ dấu), lưu ở `auth_user.name_folded`: "ưu" và "uu"
/// cùng tìm ra "Ưu", trên cả hai database.
pub(crate) fn name_folded(name: &str) -> String {
    autoxide_kernel::search::fold(name)
}

/// Tìm toàn văn trong danh sách người dùng: theo từ / đầu từ, xếp theo mức khớp, trang keyset.
pub(crate) const USER_SEARCH: TextSearch<UserRow> =
    TextSearch::new(UserRow::SEARCH_TEXT, UserRow::ID);

pub(crate) fn email_taken(email: &str) -> Error {
    Error::conflict(
        "auth.email_taken",
        "A user with the email `{email}` already exists. Use another email, or sign in with \
         this one.",
    )
    .with_param("email", email)
}

/// Lỗi của trường `field` nếu `raw` (người gửi viết, chưa chuẩn hoá) không phải địa chỉ email hợp lệ — luật chung của
/// kernel (`email::checked`, như `#[validate(email)]`): mã lỗi nói rõ phải sửa gì (`email`, `email_mixed_scripts`,
/// `email_confusable`).
pub(crate) fn check_email_field(field: &str, raw: &str) -> Option<FieldError> {
    let mut problems = Vec::new();
    autoxide_kernel::unstable::email::checked(raw, field, &mut problems);
    problems.into_iter().next()
}

pub(crate) fn check_name(name: &str) -> Option<FieldError> {
    let length = name.chars().count();
    (!(1..=NAME_MAX_LENGTH).contains(&length)).then(|| {
        FieldError::new("name", "length", "must be between 1 and {name_max_length} characters long")
            .with_param("name_max_length", NAME_MAX_LENGTH)
    })
}

/// Lỗi khi tài khoản đã bị khoá.
pub(crate) fn user_disabled() -> Error {
    Error::forbidden(
        "auth.user_disabled",
        "This account is disabled. Ask an administrator to enable it.",
    )
}

/// Khoá dòng người dùng `id` tới hết transaction (`rows::lock_one`).
async fn lock_row(transaction: &TenantTx, id: Uuid) -> Result<(), Error> {
    transaction.find::<UserRow>().filter(UserRow::ID.eq(id)).for_update().one().await?;
    Ok(())
}

/// Cờ "tài khoản có mật khẩu" chọn trong câu (không đọc hash ra): `x` hay `NULL`, chạy như nhau trên SQLite và
/// Postgres.
fn password_flag() -> Expr<UserRow, Option<String>> {
    Expr::case_when(
        UserRow::PASSWORD_HASH.is_not_null(),
        Expr::value(Some("x".to_owned())),
        Expr::value(None),
    )
}

pub(crate) fn invalid_credentials() -> Error {
    Error::unauthenticated("auth.invalid_credentials", "The email or password is incorrect.")
}

/// Lỗi khi không có người dùng `id`.
pub(crate) fn user_not_found(id: Uuid) -> Error {
    Error::not_found("auth.user_not_found", "User `{id}` does not exist.").with_param("id", id)
}

/// Lỗi khi việc chỉ dành cho người thật (mật khẩu, email, xoá qua `/users`, xem như) nhắm vào tài khoản dịch vụ `id`.
pub(crate) fn not_a_person(id: Uuid) -> Error {
    Error::conflict(
        "auth.not_a_person",
        "User `{id}` is a service account, not a person: it has no password or email and never signs in. \
         Manage it with /api/v1/auth/service-accounts/{id}.",
    )
    .with_param("id", id)
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod account_tests;

#[cfg(test)]
mod update_tests;

#[cfg(test)]
mod admin_tests;
#[cfg(test)]
mod delete_tests;

#[cfg(test)]
mod labels_tests;
