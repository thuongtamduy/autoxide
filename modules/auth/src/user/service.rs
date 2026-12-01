//! Service của tài khoản người dùng: mọi logic về người dùng nằm ở đây. Handler REST,
//! lệnh CLI và tool MCP (ở các mục sau) chỉ gọi vào đây.

use autoxide_kernel::access::Realm;
use autoxide_kernel::time::Timestamp;
use std::collections::HashMap;

use autoxide_kernel::db::{Expr, Queries as _, TenantKey, TenantTx, is_unique_violation};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tokens::OneTimeTokens;
use uuid::Uuid;

use super::entity::{self, UserRow};
use crate::api::{Accounts, NewAccount, User, Users};
use crate::events;
use crate::password::{self, Passwords, Verification};
use crate::session::SessionService;
use autoxide_kernel::event::{Actor, Outbox};
use autoxide_kernel::tenancy::TenantContext;
use serde_json::json;

mod credentials;

/// Độ dài tối đa của email (RFC 5321) và của tên hiển thị, theo ký tự.
const EMAIL_MAX_LENGTH: usize = 254;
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

/// Dữ liệu để tạo một người dùng.
#[derive(Debug, Clone)]
pub(crate) struct NewUser {
    pub email: String,
    pub name: String,
    /// `None`: tài khoản chưa có mật khẩu (đặt sau, vd qua đường dẫn đặt lại mật khẩu).
    pub password: Option<String>,
}

/// Thay đổi cho một người dùng; trường `None` giữ nguyên.
#[derive(Debug, Clone, Default)]
pub(crate) struct UserChanges {
    pub name: Option<String>,
    /// `true`: khoá; `false`: mở khoá.
    pub disabled: Option<bool>,
    /// Ngôn ngữ ưa thích: `Some(None)` bỏ đặt (D-308).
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
// database của khách đó, chỉ với dòng của khách đó (bước 33).
pub(crate) struct UserService {
    passwords: Passwords,
    outbox: Outbox,
}

impl UserService {
    pub(crate) fn new(passwords: Passwords, outbox: Outbox) -> Self {
        UserService { passwords, outbox }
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

    /// Tạo tài khoản người mua của khách `tenant` (D-309): không role, không permission.
    pub(crate) async fn create_customer(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        input: NewUser,
    ) -> Result<User, Error> {
        self.create_in(tenant, actor, input, false, Realm::Customer).await
    }

    async fn create_in(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        input: NewUser,
        admin: bool,
        realm: Realm,
    ) -> Result<User, Error> {
        let email = autoxide_kernel::email::normalize(&input.email);
        let name = input.name.trim().to_owned();
        let mut problems = Vec::new();
        problems.extend(check_email_field("email", &email));
        problems.extend(check_name(&name));
        if let Some(password) = &input.password {
            problems.extend(self.password_problem(tenant, "password", password).await?);
        }
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }

        // Hash TRƯỚC khi ghi: không giữ kết nối ghi trong lúc hash (luật dữ liệu).
        let password_hash = match input.password {
            Some(password) => Some(self.passwords.hash(password).await?),
            None => None,
        };
        let now = now();
        let transaction = tenant.db().begin_write().await?;
        let row = UserRow {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            email: email.clone(),
            search_text: search_text(&email, &name),
            name,
            password_hash,
            disabled_at: None,
            email_verified_at: None,
            created_at: now,
            updated_at: now,
            last_sign_in_at: None,
            locale: None,
            time_zone: None,
            realm: entity::realm_str(realm).to_owned(),
            phone_key: None,
        };
        transaction.insert(row.clone()).exec().await.map_err(|error| {
            // Hai request tạo cùng email đồng thời: index unique quyết bên nào thắng.
            if is_unique_violation(&error) { email_taken(&email) } else { error }
        })?;
        if admin {
            crate::role::grant_admin(&transaction, tenant, row.id).await?;
        }
        let after = Some(json!({"email": row.email, "name": row.name, "admin": admin}));
        let event = events::UserCreated { before: None, after };
        self.outbox
            .record(&transaction, tenant, actor, events::user_subject(row.id), &event)
            .await?;
        transaction.commit().await?;
        tracing::info!(user_id = %row.id, admin, "user created");
        Ok(row.into())
    }

    /// Đổi tên và/hoặc khoá, mở khoá người dùng `id`. Khoá thì đăng xuất người đó ở
    /// mọi nơi; không khoá được admin cuối cùng còn hoạt động.
    /// `expected`: phiên bản (`updated_at`) người gọi đã đọc; khác thì lỗi 412 (D-084).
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
        let before = transaction
            .find::<UserRow>()
            .filter(UserRow::ID.eq(id))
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
        // vì deadlock (D-156).
        let admins_before = if changes.disabled == Some(true) {
            lock_row(&transaction, id).await?;
            crate::role::count_active_admins(&transaction).await?
        } else {
            0
        };
        let now = now();
        let mut update = transaction.update::<UserRow>().set(UserRow::UPDATED_AT, now);
        if let Some(name) = name {
            update = update.set(UserRow::SEARCH_TEXT, search_text(&before.email, &name));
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
            revoke_durable_grants_in(&transaction, tenant, &self.outbox, actor, id, "disabled")
                .await?;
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
        let event =
            events::UserUpdated { before: Some(snapshot(&before)), after: Some(snapshot(&row)) };
        self.outbox.record(&transaction, tenant, actor, events::user_subject(id), &event).await?;
        transaction.commit().await?;
        tracing::info!(user_id = %id, disabled = ?changes.disabled, "user changed");
        Ok(row.into())
    }

    /// Xoá hẳn tài khoản `id` cùng mọi dữ liệu của nó trong module `auth` (phiên, key,
    /// passkey, MFA… xoá theo foreign key; token đặt lại mật khẩu và xác minh email trong
    /// bảng `auth_tokens` của kernel thì xoá ở đây, cùng transaction). Phát event [`USER_DELETED`] trong cùng
    /// transaction để các module khác xoá phần dữ liệu của người đó. Không xoá được
    /// admin cuối cùng còn hoạt động.
    ///
    /// [`USER_DELETED`]: autoxide_kernel::privacy::USER_DELETED
    pub(crate) async fn delete(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        id: Uuid,
    ) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        // Dòng người dùng trước, role toàn quyền sau (xem `update`).
        lock_row(&transaction, id).await?;
        let admins_before = crate::role::count_active_admins(&transaction).await?;
        let deleted = transaction.delete::<UserRow>().filter(UserRow::ID.eq(id)).exec().await?;
        if deleted == 0 {
            transaction.rollback().await?;
            return Err(user_not_found(id));
        }
        if admins_before > 0 && crate::role::count_active_admins(&transaction).await? == 0 {
            transaction.rollback().await?;
            return Err(crate::role::last_admin());
        }
        autoxide_kernel::tokens::OneTimeTokens::new("auth")
            .forget(&transaction, tenant, &id.to_string())
            .await?;
        // Liên kết đăng nhập ngoài (bước 40 P3): không có foreign key, xoá cùng transaction.
        crate::oidc::identity::delete_for_user(&transaction, id).await?;
        // Liên kết SCIM (bước 66): không có foreign key, xoá cùng transaction.
        crate::scim::forget_user(&transaction, id).await?;
        // Token SCIM và vai người cấu hình nhà cung cấp đăng nhập: không để lại thứ mồ côi.
        revoke_durable_grants_in(&transaction, tenant, &self.outbox, actor, id, "deleted").await?;
        // Chỉ ghi id: audit log không giữ lại email hay tên của người đã xin xoá.
        let event =
            events::UserDeleted { before: Some(serde_json::json!({"id": id})), after: None };
        self.outbox.record(&transaction, tenant, actor, events::user_subject(id), &event).await?;
        transaction.commit().await?;
        tracing::info!(user_id = %id, "user deleted");
        Ok(())
    }

    /// Nhân sự có email `email` (so sánh sau khi chuẩn hoá).
    pub(crate) async fn find_by_email(
        &self,
        tenant: &TenantContext,
        email: &str,
    ) -> Result<Option<User>, Error> {
        self.find_by_email_in(tenant, Realm::Staff, email).await
    }

    /// Tài khoản `realm` có email `email` (D-309: cùng email có thể là nhân sự và người mua).
    pub(crate) async fn find_by_email_in(
        &self,
        tenant: &TenantContext,
        realm: Realm,
        email: &str,
    ) -> Result<Option<User>, Error> {
        let row = tenant
            .db()
            .read()
            .find::<UserRow>()
            .filter(UserRow::REALM.eq(entity::realm_str(realm).to_owned()))
            .filter(UserRow::EMAIL.eq(autoxide_kernel::email::normalize(email)))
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
        let row = transaction
            .find::<UserRow>()
            .filter(UserRow::ID.eq(id))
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
        Ok(row.email)
    }

    /// Một trang người dùng, mới tạo trước (mặc định). `search`: chỉ những người có
    /// email hoặc tên chứa chuỗi đó (không phân biệt hoa thường).
    pub(crate) async fn list(
        &self,
        tenant: &TenantContext,
        search: Option<&str>,
        status: Option<UserStatus>,
        page: &PageRequest,
    ) -> Result<Page<User>, Error> {
        self.list_in(tenant, Realm::Staff, search, status, page).await
    }

    /// Như [`list`](Self::list), cho tài khoản `realm` (người mua: `GET /customers`).
    pub(crate) async fn list_in(
        &self,
        tenant: &TenantContext,
        realm: Realm,
        search: Option<&str>,
        status: Option<UserStatus>,
        page: &PageRequest,
    ) -> Result<Page<User>, Error> {
        let read = tenant.db().read();
        let mut select =
            read.find::<UserRow>().filter(UserRow::REALM.eq(entity::realm_str(realm).to_owned()));
        if let Some(search) = search.map(str::trim).filter(|search| !search.is_empty()) {
            // Không có index nào giúp được tìm "chứa": quét bảng người dùng. Cột lưu sẵn dạng bỏ dấu, viết thường.
            select = select
                .filter(UserRow::SEARCH_TEXT.contains(&autoxide_kernel::search::fold(search)));
        }
        select = match status {
            Some(UserStatus::Active) => select.filter(UserRow::DISABLED_AT.is_null()),
            Some(UserStatus::Disabled) => select.filter(UserRow::DISABLED_AT.is_not_null()),
            None => select,
        };
        let page = select.page(UserRow::ID, page).await?;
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
    /// `fallback` (ngôn ngữ của request gốc) (D-308).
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
    /// khẩu chưa, và có role bắt buộc MFA mà chưa bật MFA (D-308). Đường nóng:
    /// trước đây là bốn câu (dòng người dùng, `facts` hai câu, `mfa_pending`) — D-319.
    pub(crate) async fn own_account(
        &self,
        tenant: &TenantContext,
        id: Uuid,
    ) -> Result<Option<OwnAccount>, Error> {
        let read = tenant.db().read();
        let pending = Expr::case_when(
            crate::role::holds_mfa_role(&read)
                .with(!crate::role::has_second_factor_condition(&read)),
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
        ) = (row.0, row.1, row.2, row.3, row.4, row.5, row.6, row.7, row.8);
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
        // Một câu cho cả trang (D-319): cờ MFA là câu con trong cột chọn, không phải câu thứ hai. Chỉ cần biết có hay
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

impl UserService {
    /// Khoá tài khoản `id` trong `transaction` khi chủ của nó báo "không phải tôi" sau một lần
    /// đổi email (`email_report.rs`): kẻ chiếm đã biết mật khẩu (đổi email cần nó) và có thể đã
    /// gắn MFA hay passkey của nó. Bỏ mật khẩu (không đăng nhập bằng mật khẩu được nữa; chủ
    /// tài khoản đặt lại qua mail), thu hồi mọi phiên, refresh token, API key, passkey, mọi
    /// token xác minh email / đặt lại mật khẩu / link đăng nhập / xác nhận lại, liên kết nhà
    /// cung cấp ngoài, và tắt TOTP kèm recovery code.
    pub(crate) async fn lock_out_in(
        &self,
        tenant: &TenantContext,
        transaction: &TenantTx,
        actor: Actor,
        id: Uuid,
    ) -> Result<(), Error> {
        transaction
            .update::<UserRow>()
            .set(UserRow::PASSWORD_HASH, None)
            .set(UserRow::UPDATED_AT, now())
            .filter(UserRow::ID.eq(id))
            .exec()
            .await?;
        SessionService::revoke_user(transaction, id).await?;
        SessionService::drop_mfa_challenges(transaction, id).await?;
        crate::passkey::drop_ceremonies_in(transaction, id).await?;
        crate::passkey::remove_all_in(transaction, tenant, &self.outbox, actor, id, false).await?;
        crate::api_key::revoke_all_in(transaction, tenant, &self.outbox, actor, id).await?;
        crate::mfa::remove_in(transaction, tenant, &self.outbox, actor, id, false).await?;
        let subject = id.to_string();
        // Link đăng nhập và token xác nhận lại đang chờ cũng là cửa vào của kẻ chiếm (link gửi tới
        // email của nó trước khi bị khoá); liên kết nhà cung cấp ngoài nó đã gắn cũng vậy — gỡ như
        // đặt lại mật khẩu kiểu `Recovery` (rà soát bảo mật 2026-11).
        for purpose in ["email_verification", "password_reset", "login_link", "reauth"] {
            OneTimeTokens::new("auth").revoke(transaction, tenant, purpose, &subject).await?;
        }
        self.forget_identities(transaction, tenant, actor, id).await?;
        revoke_durable_grants_in(transaction, tenant, &self.outbox, actor, id, "locked_out")
            .await?;
        Ok(())
    }
}

/// Thu hồi các uỷ quyền BỀN tài khoản `id` đã tạo — thứ có sức mạnh đo bằng quyền hiện tại (hay
/// sau này) của tài khoản: token SCIM nó tạo, và vai "người cấu hình" của nhà cung cấp đăng nhập ngoài
/// (tự liên kết). Gọi ở mọi đường khoá hết cửa vào (`lock_out_in`, nhận lại tài khoản chưa xác minh)
/// và khi khoá tài khoản — không thì mở khoá lại làm chúng sống lại (D-20261125-durable-grants).
///
/// Ghi thêm event `auth.access_revoked` (hợp đồng `autoxide_kernel::accounts::ACCESS_REVOKED`, lý do `reason`):
/// module khác dừng thứ tài khoản dựng để làm thay nó (luật tự động của `automations`) mà không đọc bảng của
/// `auth` (D-20261126-automation-owner-revoked).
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
    // Client MCP người dùng đã duyệt cũng làm thay họ (D-20261126-mcp-oauth mục 9).
    crate::oauth::revoke_user_grants_in(connection, tenant, outbox, actor, id).await?;
    let event = events::AccessRevoked {
        before: None,
        after: Some(serde_json::json!({"user_id": id, "reason": reason})),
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
    async fn find(&self, tenant: &TenantContext, id: Uuid) -> Result<Option<User>, Error> {
        self.get(tenant, id).await
    }
}

#[autoxide_kernel::async_trait]
impl crate::api::TenantAdmins for UserService {
    async fn admins(&self, tenant: &TenantContext) -> Result<Vec<User>, Error> {
        let read = tenant.db().read();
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
fn snapshot(row: &UserRow) -> serde_json::Value {
    json!({
        "email": row.email,
        "name": row.name,
        "disabled_at": row.disabled_at,
        "locale": row.locale,
        "time_zone": row.time_zone,
    })
}

/// Ngôn ngữ ưa thích: mã BCP 47 mà máy chủ có bản dịch (`en`, `vi`), dạng chuẩn.
fn check_locale(raw: &str) -> Result<String, FieldError> {
    autoxide_kernel::i18n::canonical_locale(raw.trim())
        .and_then(|locale| autoxide_kernel::i18n::Language::from_tag(&locale))
        .map(|language| language.tag().to_owned())
        .ok_or_else(|| FieldError::new("locale", "invalid", "must be `en` or `vi`"))
}

/// Bây giờ, cắt tới micro giây: Postgres lưu tới micro giây, SQLite lưu nguyên.
/// Cắt trước để hai database trả về cùng một giá trị.
/// Email và tên viết thường, bỏ dấu, lưu ở `auth_user.search_text` để tìm (m0016, m0017):
/// "dat" tìm ra "Đạt".
pub(crate) fn search_text(email: &str, name: &str) -> String {
    autoxide_kernel::search::fold(&format!("{email} {name}"))
}

fn now() -> Timestamp {
    Timestamp::now()
}

pub(crate) fn email_taken(email: &str) -> Error {
    Error::conflict(
        "auth.email_taken",
        "A user with the email `{email}` already exists. Use another email, or sign in with \
         this one.",
    )
    .with_param("email", email)
}

/// Lỗi của trường `field` nếu `email` (đã chuẩn hoá) không phải địa chỉ email hợp lệ.
pub(crate) fn check_email_field(field: &str, email: &str) -> Option<FieldError> {
    let valid = email.chars().count() <= EMAIL_MAX_LENGTH && html5_email(email);
    (!valid).then(|| {
        FieldError::new(
            field,
            "email",
            "must be a valid email address of at most {email_max_length} characters",
        )
        .with_param("email_max_length", EMAIL_MAX_LENGTH)
    })
}

fn check_name(name: &str) -> Option<FieldError> {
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

/// Khoá dòng người dùng `id` tới hết transaction (`rows::lock_one`, D-181).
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

#[cfg(test)]
mod tests;

#[cfg(test)]
mod account_tests;

#[cfg(test)]
mod update_tests;

/// Địa chỉ có dạng email theo luật HTML5 (`input type=email`) mà module dùng từ đầu (trước là `validator`, giữ nguyên
/// luật khi bỏ thư viện): phần trước `@` chỉ chữ số Latin, chữ cái Latin và `.!#$%&'*+/=?^_`{|}~-` (tối đa 64 ký tự);
/// tên miền gồm các nhãn ASCII 1–63 ký tự chữ / số / `-` (không mở đầu hay kết thúc bằng `-`), hay một địa chỉ IP trong
/// `[…]` (tối đa 255 ký tự); tên miền Unicode (`tên.vn`) qua bước chuyển IDNA (UTS 46) rồi xét lại như vậy — đúng thứ tự
/// của `validator` 0.21, nên ký tự đảo chiều, ký tự toàn khổ hay nhãn mở đầu bằng dấu kết hợp bị từ chối như trước.
fn html5_email(email: &str) -> bool {
    const USER_EXTRA: &str = ".!#$%&'*+/=?^_`{|}~-";
    let Some((user, domain)) = email.rsplit_once('@') else { return false };
    if user.chars().count() > 64 || domain.chars().count() > 255 {
        return false;
    }
    let user_ok = !user.is_empty()
        && user.chars().all(|c| c.is_ascii_alphanumeric() || USER_EXTRA.contains(c));
    user_ok
        && (ascii_domain(domain)
            || idna::domain_to_ascii(domain).is_ok_and(|ascii| ascii_domain(&ascii)))
}

/// Tên miền ASCII (các nhãn 1–63 ký tự chữ / số / `-`, không mở đầu hay kết thúc bằng `-`) hay IP trong `[…]`.
fn ascii_domain(domain: &str) -> bool {
    domain.split('.').all(domain_label) || ip_literal(domain)
}

/// Một nhãn ASCII của tên miền: 1–63 ký tự chữ / số / `-`, không mở đầu hay kết thúc bằng `-`.
fn domain_label(label: &str) -> bool {
    (1..=63).contains(&label.len())
        && label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        && !label.starts_with('-')
        && !label.ends_with('-')
}

/// Tên miền kết thúc bằng một địa chỉ IP trong ngoặc vuông (`[127.0.0.1]`, `[2001:db8::1]`).
fn ip_literal(domain: &str) -> bool {
    let Some(inner) =
        domain.strip_suffix(']').and_then(|rest| rest.rsplit_once('[')).map(|(_, ip)| ip)
    else {
        return false;
    };
    !inner.is_empty()
        && inner.chars().all(|c| c.is_ascii_hexdigit() || c == ':' || c == '.')
        && inner.parse::<std::net::IpAddr>().is_ok()
}

#[cfg(test)]
mod email_rule_tests {
    use super::html5_email;

    // Cùng các ca của bộ test `validator` (lấy từ Django) mà module từng dùng: luật không đổi khi bỏ thư viện.
    #[test]
    fn luat_email_html5_nhu_truoc() {
        let cases = [
            ("email@here.com", true),
            ("weirder-email@here.and.there.com", true),
            (r#"!def!xyz%abc@example.com"#, true),
            ("email@[127.0.0.1]", true),
            ("email@[2001:dB8::1]", true),
            ("email@[2001:dB8:0:0:0:0:0:1]", true),
            ("email@[::fffF:127.0.0.1]", true),
            ("example@valid-----hyphens.com", true),
            ("example@valid-with-hyphens.com", true),
            ("test@domain.with.idn.tld.उदाहरण.परीक्षा", true),
            (r#""test@test"@example.com"#, false),
            ("a@atm.aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", true),
            ("a@aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa.atm", true),
            ("a@atm.aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", false),
            ("", false),
            ("abc", false),
            ("abc@", false),
            ("abc@bar", true),
            ("a @x.cz", false),
            ("abc@.com", false),
            ("something@@somewhere.com", false),
            ("email@127.0.0.1", true),
            ("email@[127.0.0.256]", false),
            ("email@[2001:db8::12345]", false),
            ("email@[2001:db8:0:0:0:0:1]", false),
            ("email@[::ffff:127.0.0.256]", false),
            ("example@invalid-.com", false),
            ("example@-invalid.com", false),
            ("example@invalid.com-", false),
            ("example@inv-.alid-.com", false),
            ("example@inv-.-alid.com", false),
            ("test@example.com\n\n<script src=\"x.js\">", false),
            ("trailingdot@shouldfail.com.", false),
            ("a@b.com\n", false),
            ("a\n@b.com", false),
            ("a@[127.0.0.1]\n", false),
            ("John.Doe@exam_ple.com", false),
            ("ada@tên.vn", true),
            // Kiểm độc lập #731: ký tự đảo chiều (RLO, LRI), `@` toàn khổ, nhãn mở đầu bằng dấu kết hợp — `validator`
            // từ chối qua IDNA; địa chỉ như vậy hiển thị thành địa chỉ khác (giả mạo).
            ("a@exa\u{202E}mple.com", false),
            ("a@a\u{2066}b.com", false),
            ("a@b\u{FF20}c.com", false),
            ("a@x.\u{301}com", false),
        ];
        for (input, expected) in cases {
            assert_eq!(html5_email(input), expected, "{input:?}");
        }
    }
}
