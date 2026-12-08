//! Hồ sơ khách (bước 47 mục 1): nhận diện theo tài khoản người mua hay số điện thoại, đăng ký tại
//! quầy, đọc / sửa theo phạm vi của nhân viên, che liên hệ.
//!
//! Một hồ sơ cho mỗi người mua trong khách: `user_id` (tài khoản) và / hoặc `phone_key` (HMAC của
//! số theo khách — cùng hàm `orders` dùng cho `buyer_key`). Hồ sơ theo số chỉ gắn vào tài khoản khi
//! số của tài khoản đã xác thực (bước 37) — không thì ai cũng nhận được lịch sử, điểm của người khác.

use autoxide_kernel::access::{OrgTarget, Principal};
use autoxide_kernel::db::{Cond, Handle, InTenant, Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::Actor;
use autoxide_kernel::tenancy::{OrgId, TenantContext, root_of};
use autoxide_kernel::time::{Date, Timestamp};
use autoxide_kernel::unstable::phone::PhoneNumber;
use serde_json::{Map, Value};
use uuid::Uuid;

use crate::entity::profile;
use crate::errors;
use crate::events::{
    ContactRevealedSnapshot, ProfileCreated, ProfileCreatedSnapshot, ProfileLinked,
    ProfileLinkedSnapshot, ProfileUpdated, ProfileUpdatedSnapshot,
};
use crate::permissions::{MANAGE, READ};
use crate::service::{CUSTOMER, CustomersService, DEFAULT_COUNTRY, now};
use autoxide_kernel::event::Change;

/// Giới tính khách tự khai (tuỳ chọn).
pub(crate) const GENDERS: [&str; 3] = ["female", "male", "other"];

/// Thông tin của khách nhân viên nhập hay người mua tự sửa. `None`: giữ nguyên.
#[derive(Debug, Clone, Default)]
pub(crate) struct Details {
    pub full_name: Option<String>,
    pub email: Option<String>,
    pub birthday: Option<Date>,
    pub gender: Option<String>,
    pub custom_fields: Option<Map<String, Value>>,
}

/// Đăng ký tại quầy.
#[derive(Debug, Clone)]
pub(crate) struct Registration {
    pub phone: String,
    /// Nút nơi khách đăng ký; `None`: nút gốc.
    pub org_id: Option<Uuid>,
    pub details: Details,
}

/// Liên hệ đầy đủ (chỉ cho người có `customers.contact.reveal`, có audit).
#[derive(Debug, Clone)]
pub(crate) struct Contact {
    pub phone: Option<String>,
    pub email: Option<String>,
}

/// Bộ lọc danh sách hồ sơ; mọi trường tuỳ chọn, kết hợp AND.
#[derive(Debug, Clone, Default)]
pub(crate) struct ProfileFilter {
    /// Tên (không dấu), số điện thoại (chuẩn hoá rồi băm) hay email.
    pub q: Option<String>,
    pub group_id: Option<Uuid>,
    pub tier: Option<String>,
    pub tag_ids: Vec<Uuid>,
    pub org_id: Option<Uuid>,
}

impl CustomersService {
    /// Hồ sơ `id` của khách, không kiểm quyền. `handle`: kết nối đọc hay transaction ghi của khách
    /// (handle đã lọc theo khách).
    pub(crate) async fn find_profile<H: Handle<Access = InTenant>>(
        &self,
        handle: &H,
        id: Uuid,
    ) -> Result<Option<profile::Model>, Error> {
        handle.find::<profile::Model>().filter(profile::Model::ID.eq(id)).one().await
    }

    async fn by_user<H: Handle<Access = InTenant>>(
        handle: &H,
        user_id: Uuid,
    ) -> Result<Option<profile::Model>, Error> {
        handle
            .find::<profile::Model>()
            .filter(profile::Model::USER_ID.eq(Some(user_id)))
            .one()
            .await
    }

    async fn by_phone_key<H: Handle<Access = InTenant>>(
        handle: &H,
        key: &str,
    ) -> Result<Option<profile::Model>, Error> {
        handle
            .find::<profile::Model>()
            .filter(profile::Model::PHONE_KEY.eq(Some(key.to_owned())))
            .one()
            .await
    }

    /// Hồ sơ của tài khoản `user_id`, tạo khi chưa có (`org` là nút của lần gặp đầu). Số đã xác
    /// thực của tài khoản trùng một hồ sơ theo số chưa có chủ → gắn hồ sơ đó vào tài khoản.
    pub(crate) async fn profile_for_user(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
        org: OrgId,
        actor: Actor,
    ) -> Result<profile::Model, Error> {
        if let Some(found) = Self::by_user(&tenant.db().read(), user_id).await? {
            return Ok(found);
        }
        // Gọi ra ngoài transaction ghi: đọc số đã xác thực của `compliance`.
        let verified = match &self.accounts {
            Some(accounts) => accounts.verified_phone(tenant.id(), user_id).await?,
            None => None,
        };
        let key = match &verified {
            Some(phone) => Some(self.phone_key(tenant.id(), phone).await?),
            None => None,
        };
        let transaction = tenant.db().begin_write().await?;
        if let Some(found) = Self::by_user(&transaction, user_id).await? {
            return Ok(found);
        }
        let at = now();
        if let (Some(phone), Some(key)) = (&verified, &key) {
            // Hồ sơ theo số chưa có chủ: gắn vào tài khoản (câu cập nhật có điều kiện — hai lần gắn
            // cùng lúc chỉ một bên thắng).
            let linked = transaction
                .update::<profile::Model>()
                .set(profile::Model::USER_ID, Some(user_id))
                .set(profile::Model::PHONE, Some(phone.as_str().to_owned()))
                .set(profile::Model::UPDATED_AT, at)
                .filter(profile::Model::PHONE_KEY.eq(Some(key.clone())))
                .filter(profile::Model::USER_ID.is_null())
                .exec()
                .await?;
            if linked == 1 {
                let row = Self::by_user(&transaction, user_id)
                    .await?
                    .ok_or_else(|| Error::internal("linked customer profile vanished"))?;
                self.outbox
                    .record(
                        &transaction,
                        tenant,
                        actor,
                        Some(subject(row.id)),
                        &ProfileLinked(Change::created(ProfileLinkedSnapshot {
                            profile_id: row.id,
                            org_id: row.org_id,
                            user_id,
                        })),
                    )
                    .await?;
                transaction.commit().await?;
                return Ok(row);
            }
        }
        // Số đã thuộc hồ sơ của tài khoản khác: tạo hồ sơ không mang số.
        let key = match &key {
            Some(key) if Self::by_phone_key(&transaction, key).await?.is_none() => {
                Some(key.clone())
            }
            _ => None,
        };
        let phone = key.as_ref().and(verified.as_ref()).map(|phone| phone.as_str().to_owned());
        let row = new_row(tenant, org, Some(user_id), key, phone, at);
        let Some(row) = self.insert_profile(&transaction, tenant, row, actor, "account").await?
        else {
            drop(transaction);
            // Request khác vừa tạo hồ sơ của tài khoản (hay vừa lấy số này): đọc lại trên kết nối ghi
            // (transaction ngắn) để thấy dòng vừa được commit.
            let reread = tenant.db().begin_write().await?;
            let found = Self::by_user(&reread, user_id).await?;
            reread.commit().await?;
            return found.ok_or_else(errors::busy);
        };
        transaction.commit().await?;
        Ok(row)
    }

    /// Hồ sơ theo khoá số điện thoại `key` (đơn của khách vãng lai), tạo khi chưa có.
    pub(crate) async fn profile_for_phone_key(
        &self,
        tenant: &TenantContext,
        key: &str,
        org: OrgId,
    ) -> Result<profile::Model, Error> {
        if let Some(found) = Self::by_phone_key(&tenant.db().read(), key).await? {
            return Ok(found);
        }
        let transaction = tenant.db().begin_write().await?;
        if let Some(found) = Self::by_phone_key(&transaction, key).await? {
            return Ok(found);
        }
        let row = new_row(tenant, org, None, Some(key.to_owned()), None, now());
        let Some(row) =
            self.insert_profile(&transaction, tenant, row, Actor::system(), "order").await?
        else {
            drop(transaction);
            let reread = tenant.db().begin_write().await?;
            let found = Self::by_phone_key(&reread, key).await?;
            reread.commit().await?;
            return found.ok_or_else(|| Error::internal("customer profile by phone vanished"));
        };
        transaction.commit().await?;
        Ok(row)
    }

    async fn insert_profile(
        &self,
        connection: &TenantTx,
        tenant: &TenantContext,
        row: profile::Model,
        actor: Actor,
        source: &str,
    ) -> Result<Option<profile::Model>, Error> {
        // Chèn "trùng thì bỏ qua" (unique theo tài khoản / theo số): hai request tạo cùng lúc trên
        // Postgres không thành lỗi 500; bên thua đọc lại hồ sơ của bên thắng. Đích xung đột rỗng
        // (`ON CONFLICT DO NOTHING`): bỏ qua khi trùng BẤT KỲ khoá unique nào (tài khoản hay số).
        let id = row.id;
        let inserted = connection.insert(row).on_conflict_do_nothing([]).exec().await?;
        if inserted == 0 {
            return Ok(None);
        }
        let row = self
            .find_profile(connection, id)
            .await?
            .ok_or_else(|| Error::internal("new customer profile vanished"))?;
        self.outbox
            .record(
                connection,
                tenant,
                actor,
                Some(subject(row.id)),
                &ProfileCreated(Change::created(ProfileCreatedSnapshot {
                    profile_id: row.id,
                    org_id: row.org_id,
                    user_id: row.user_id,
                    source: source.to_owned(),
                })),
            )
            .await?;
        self.schedule_evaluation(connection, tenant, row.id).await?;
        Ok(Some(row))
    }

    /// Đăng ký khách tại quầy theo số điện thoại (`customers.manage` ở nút đăng ký). Số đã có hồ
    /// sơ → 409 `customers.phone_taken` kèm ID hồ sơ đó nếu người gọi đọc được nó, không thì
    /// `customers.phone_taken_elsewhere` (không nêu gì về hồ sơ). Hồ sơ chưa thuộc tài khoản nào cho tới khi
    /// chủ số xác thực số.
    pub(crate) async fn register(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        input: Registration,
    ) -> Result<profile::Model, Error> {
        let mut problems = Vec::new();
        let phone = PhoneNumber::parse(&input.phone, DEFAULT_COUNTRY);
        if phone.is_none() {
            problems.push(FieldError::new(
                "phone",
                "phone",
                "must be a phone number like `0912345678` or `+84912345678`",
            ));
        }
        let details = self.check_details(tenant, input.details, None, true, &mut problems).await?;
        let phone = match phone {
            Some(phone) if problems.is_empty() => phone,
            _ => return Err(Error::validation(problems)),
        };
        let org = OrgId::from_uuid(input.org_id.unwrap_or_else(|| root_of(tenant.id()).as_uuid()));
        let key = self.phone_key(tenant.id(), &phone).await?;
        let transaction = tenant.db().begin_write().await?;
        principal.require_write_at(&transaction, &MANAGE, OrgTarget::unowned(org)).await?;
        if let Some(existing) = Self::by_phone_key(&transaction, &key).await? {
            return Err(Self::taken(&transaction, principal, &existing).await);
        }
        let mut row =
            new_row(tenant, org, None, Some(key.clone()), Some(phone.as_str().to_owned()), now());
        apply_details(&mut row, details);
        let Some(row) = self
            .insert_profile(&transaction, tenant, row, Actor::user(principal.user_id()), "counter")
            .await?
        else {
            drop(transaction);
            // Request khác vừa đăng ký cùng số.
            let reread = tenant.db().begin_write().await?;
            let existing = Self::by_phone_key(&reread, &key).await?;
            let error = match existing {
                Some(row) => Self::taken(&reread, principal, &row).await,
                None => errors::busy(),
            };
            reread.commit().await?;
            return Err(error);
        };
        transaction.commit().await?;
        Ok(row)
    }

    /// Lỗi "số đã có hồ sơ" cho người gọi: nêu id hồ sơ `existing` chỉ khi người gọi đọc được nó (`customers.read`
    /// ở nút của hồ sơ, như `GET /customers/{id}`); không thì báo trùng mà không lộ gì về hồ sơ ở nhánh khác.
    async fn taken<D: autoxide_kernel::db::Executor>(
        db: &D,
        principal: &Principal,
        existing: &profile::Model,
    ) -> Error {
        let target = OrgTarget::unowned(OrgId::from_uuid(existing.org_id));
        match principal.check(db, &READ, target).await {
            Ok(autoxide_kernel::access::Decision::Allow) => errors::phone_taken(existing.id),
            Ok(_) => errors::phone_taken_elsewhere(),
            Err(error) => error,
        }
    }

    /// Hồ sơ `id` mà người gọi được xem (`customers.read` ở nút của hồ sơ). Ngoài phạm vi: 404.
    pub(crate) async fn get(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<profile::Model, Error> {
        self.visible(tenant, principal, &READ, id).await
    }

    async fn visible(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        permission: &autoxide_kernel::access::ScopedPermission,
        id: Uuid,
    ) -> Result<profile::Model, Error> {
        let db = tenant.db();
        let read = db.read();
        let row = self.find_profile(&read, id).await?.ok_or_else(errors::profile_not_found)?;
        principal
            .require_at(&read, permission, OrgTarget::unowned(OrgId::from_uuid(row.org_id)))
            .await
            .map_err(|error| {
                if error.code() == "org_out_of_scope" { errors::profile_not_found() } else { error }
            })?;
        Ok(row)
    }

    /// Sửa hồ sơ `id` (`customers.manage`); `expected`: `If-Match`.
    pub(crate) async fn update(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        details: Details,
        expected: Option<Timestamp>,
    ) -> Result<profile::Model, Error> {
        let current = self.visible(tenant, principal, &MANAGE, id).await?;
        let mut problems = Vec::new();
        let details =
            self.check_details(tenant, details, Some(&current), false, &mut problems).await?;
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        let actor = Actor::user(principal.user_id());
        self.save_details(tenant, Some(principal), actor, id, details, expected).await
    }

    /// Kiểm thông tin nhập; gom lỗi vào `problems`.
    async fn check_details(
        &self,
        tenant: &TenantContext,
        mut details: Details,
        current: Option<&profile::Model>,
        creating: bool,
        problems: &mut Vec<FieldError>,
    ) -> Result<Details, Error> {
        if let Some(name) = &details.full_name {
            let name = name.trim().to_owned();
            if name.chars().count() > 200 {
                problems.push(FieldError::new(
                    "full_name",
                    "length",
                    "must be at most 200 characters",
                ));
            }
            details.full_name = Some(name);
        }
        if let Some(email) = &details.email {
            details.email = if email.trim().is_empty() {
                Some(String::new())
            } else {
                autoxide_kernel::unstable::email::checked(email, "email", problems)
            };
        }
        if let Some(gender) = &details.gender
            && !gender.is_empty()
            && !GENDERS.contains(&gender.as_str())
        {
            problems.push(FieldError::new(
                "gender",
                "invalid",
                "must be `female`, `male` or `other`",
            ));
        }
        if let Some(birthday) = details.birthday
            && birthday > now().date_utc()
        {
            problems.push(FieldError::new("birthday", "invalid", "must not be in the future"));
        }
        if details.custom_fields.is_some() || creating {
            let stored: Option<Map<String, Value>> =
                current.and_then(|row| serde_json::from_str(&row.custom_fields).ok());
            match self
                .custom_fields
                .validate(
                    tenant,
                    CUSTOMER,
                    details.custom_fields.as_ref(),
                    stored.as_ref(),
                    creating,
                )
                .await
            {
                Ok(values) => details.custom_fields = Some(values),
                Err(error) if !error.fields().is_empty() => {
                    problems.extend(error.fields().iter().cloned());
                }
                Err(error) => return Err(error),
            }
        }
        Ok(details)
    }

    async fn save_details(
        &self,
        tenant: &TenantContext,
        // Nhân viên sửa hồ sơ (kiểm luật ghi ở nút của hồ sơ, trong transaction); `None`: người mua sửa hồ sơ của mình.
        staff: Option<&Principal>,
        actor: Actor,
        id: Uuid,
        details: Details,
        expected: Option<Timestamp>,
    ) -> Result<profile::Model, Error> {
        let transaction = tenant.db().begin_write().await?;
        let current = transaction
            .find::<profile::Model>()
            .filter(profile::Model::ID.eq(id))
            .for_update()
            .one()
            .await?
            .ok_or_else(errors::profile_not_found)?;
        if let Some(principal) = staff {
            // Lệnh ghi: luật ghi trong transaction (nút đang khoá, độ sâu `own`).
            let target = OrgTarget::unowned(OrgId::from_uuid(current.org_id));
            principal.require_write_at(&transaction, &MANAGE, target).await?;
        }
        if let Some(expected) = expected
            && expected != current.updated_at
        {
            return Err(autoxide_kernel::version::changed());
        }
        let mut row = current;
        let changed = apply_details(&mut row, details);
        row.updated_at = now();
        // Ghi mọi cột `apply_details` có thể đổi (cột không đổi ghi lại giá trị cũ — dòng đang khoá).
        let updated = transaction
            .update::<profile::Model>()
            .set(profile::Model::FULL_NAME, row.full_name)
            .set(profile::Model::FULL_NAME_SEARCH, row.full_name_search)
            .set(profile::Model::EMAIL, row.email)
            .set(profile::Model::EMAIL_LOWER, row.email_lower)
            .set(profile::Model::BIRTHDAY, row.birthday)
            .set(profile::Model::BIRTHDAY_MD, row.birthday_md)
            .set(profile::Model::GENDER, row.gender)
            .set(profile::Model::CUSTOM_FIELDS, row.custom_fields)
            .set(profile::Model::UPDATED_AT, row.updated_at)
            .filter(profile::Model::ID.eq(id))
            .returning()
            .await?
            .into_iter()
            .next()
            .ok_or_else(errors::profile_not_found)?;
        self.outbox
            .record(
                &transaction,
                tenant,
                actor,
                Some(subject(id)),
                &ProfileUpdated(Change::created(ProfileUpdatedSnapshot {
                    profile_id: id,
                    org_id: updated.org_id,
                    changed: changed.into_iter().map(str::to_owned).collect(),
                })),
            )
            .await?;
        transaction.commit().await?;
        Ok(updated)
    }

    /// Liên hệ đầy đủ của hồ sơ `id` (`customers.contact.reveal`); mỗi lần xem ghi event
    /// `customers.contact_revealed` → audit (người xem, hồ sơ, lý do).
    pub(crate) async fn reveal_contact(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        reason: Option<String>,
    ) -> Result<Contact, Error> {
        let row = self.visible(tenant, principal, &crate::permissions::CONTACT_REVEAL, id).await?;
        let reason = reason.map(|text| text.chars().take(200).collect::<String>());
        let transaction = tenant.db().begin_write().await?;
        self.outbox
            .record(
                &transaction,
                tenant,
                Actor::user(principal.user_id()),
                Some(subject(id)),
                &crate::events::ContactRevealed(Change::created(ContactRevealedSnapshot {
                    profile_id: id,
                    org_id: row.org_id,
                    viewer_id: principal.user_id(),
                    reason,
                })),
            )
            .await?;
        transaction.commit().await?;
        Ok(Contact { phone: row.phone, email: row.email })
    }

    /// Hồ sơ của chính người mua (tạo khi chưa có, ở nút gốc).
    pub(crate) async fn me(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
    ) -> Result<profile::Model, Error> {
        self.profile_for_user(tenant, user_id, root_of(tenant.id()), Actor::user(user_id)).await
    }

    /// Người mua tự sửa tên, email, ngày sinh, giới tính (không sửa số điện thoại — số đến từ bước
    /// xác thực của tài khoản).
    pub(crate) async fn update_me(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
        mut details: Details,
    ) -> Result<profile::Model, Error> {
        let current = self.me(tenant, user_id).await?;
        // Trường tự định nghĩa nội bộ do nhân viên điền.
        details.custom_fields = None;
        let mut problems = Vec::new();
        let details =
            self.check_details(tenant, details, Some(&current), false, &mut problems).await?;
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        self.save_details(tenant, None, Actor::user(user_id), current.id, details, None).await
    }

    /// Điều kiện tìm theo `q`: số điện thoại (băm rồi so khoá), email hay tên không dấu.
    pub(crate) async fn search_condition(
        &self,
        tenant: &TenantContext,
        q: &str,
    ) -> Result<Cond<profile::Model>, Error> {
        let q = q.trim();
        let digits = q.chars().filter(char::is_ascii_digit).count();
        if digits >= 8
            && let Some(phone) = PhoneNumber::parse(q, DEFAULT_COUNTRY)
        {
            let key = self.phone_key(tenant.id(), &phone).await?;
            return Ok(profile::Model::PHONE_KEY.eq(Some(key)));
        }
        if q.contains('@') {
            return Ok(profile::Model::EMAIL_LOWER
                .eq(Some(autoxide_kernel::unstable::email::normalize(q))));
        }
        // Cột lưu dạng `fold` (thường, không dấu): so nguyên văn với `fold(q)`, NULL không khớp.
        Ok(profile::Model::FULL_NAME_SEARCH
            .contains_verbatim(&autoxide_kernel::unstable::search::fold(q)))
    }
}

/// `customers.customer:<id>` — chủ thể của event.
pub(crate) fn subject(id: Uuid) -> String {
    format!("{CUSTOMER}:{id}")
}

fn new_row(
    tenant: &TenantContext,
    org: OrgId,
    user_id: Option<Uuid>,
    phone_key: Option<String>,
    phone: Option<String>,
    at: Timestamp,
) -> profile::Model {
    profile::Model {
        id: Uuid::now_v7(),
        tenant_id: TenantKey::new(tenant.id()),
        org_id: org.as_uuid(),
        user_id,
        phone_key,
        phone,
        email: None,
        email_lower: None,
        full_name: None,
        full_name_search: None,
        birthday: None,
        gender: None,
        tier_code: None,
        currency: None,
        total_spent_minor: 0,
        orders_count: 0,
        first_order_at: None,
        last_order_at: None,
        custom_fields: "{}".to_owned(),
        birthday_md: None,
        created_at: at,
        updated_at: at,
    }
}

/// Ghi `details` vào dòng; trả tên các trường đã đổi (cho event, không mang giá trị).
fn apply_details(row: &mut profile::Model, details: Details) -> Vec<&'static str> {
    let mut changed = Vec::new();
    if let Some(name) = details.full_name {
        let empty = name.is_empty();
        row.full_name_search = (!empty).then(|| autoxide_kernel::unstable::search::fold(&name));
        row.full_name = (!empty).then_some(name);
        changed.push("full_name");
    }
    if let Some(email) = details.email {
        let empty = email.is_empty();
        row.email_lower = (!empty).then(|| autoxide_kernel::unstable::email::normalize(&email));
        row.email = (!empty).then_some(email);
        changed.push("email");
    }
    if let Some(birthday) = details.birthday {
        row.birthday = Some(birthday);
        row.birthday_md = Some(birthday.format("%m-%d").to_string());
        changed.push("birthday");
    }
    if let Some(gender) = details.gender {
        row.gender = (!gender.is_empty()).then_some(gender);
        changed.push("gender");
    }
    if let Some(values) = details.custom_fields {
        row.custom_fields = Value::Object(values).to_string();
        changed.push("custom_fields");
    }
    changed
}
