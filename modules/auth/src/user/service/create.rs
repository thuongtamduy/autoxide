//! Tạo người dùng, chia hai bước: kiểm và hash mật khẩu NGOÀI transaction ([`UserService::prepare_new`]), rồi
//! ghi trong transaction của bên gọi ([`UserService::insert_new_in`]) — bên gọi (nhận lời mời) kiểm hạn mức gói
//! trước khi ghi gì và ghi tài khoản cùng transaction với phần còn lại.

use super::*;

/// Người dùng đã kiểm đầu vào và hash mật khẩu, chưa ghi.
#[derive(Debug, Clone)]
pub(crate) struct PreparedUser {
    row: UserRow,
}

impl PreparedUser {
    /// ID sẽ ghi (sinh sẵn, UUIDv7).
    pub(crate) fn id(&self) -> Uuid {
        self.row.id
    }
}

impl UserService {
    pub(super) async fn create_in(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        input: NewUser,
        admin: bool,
        realm: Realm,
    ) -> Result<User, Error> {
        let prepared = self.prepare_new(tenant, input, realm).await?;
        self.insert(tenant, actor, prepared, admin).await
    }

    /// Ghi tài khoản tự đăng ký (không role), cùng dấu "tự đăng ký, chưa xác minh" (`verify::mark_pending_in`) trong
    /// CÙNG transaction: tới khi người đăng ký chứng minh giữ hộp thư, tài khoản không thêm được cửa vào bền và lần xác
    /// minh đầu không kèm phiên của chính nó thì gỡ mọi cửa vào đặt trước đó.
    pub(crate) async fn insert_registered(
        &self,
        tenant: &TenantContext,
        prepared: PreparedUser,
    ) -> Result<User, Error> {
        let transaction = tenant.db().begin_write().await?;
        let user =
            self.insert_new_in(&transaction, tenant, Actor::system(), prepared, false).await?;
        crate::pending_registration::mark_pending_in(&transaction, tenant, user.id).await?;
        transaction.commit().await?;
        tracing::info!(user_id = %user.id, "account registered");
        Ok(user)
    }

    async fn insert(
        &self,
        tenant: &TenantContext,
        actor: Actor,
        prepared: PreparedUser,
        admin: bool,
    ) -> Result<User, Error> {
        let transaction = tenant.db().begin_write().await?;
        let user = self.insert_new_in(&transaction, tenant, actor, prepared, admin).await?;
        transaction.commit().await?;
        tracing::info!(user_id = %user.id, admin, "user created");
        Ok(user)
    }

    /// Kiểm đầu vào và hash mật khẩu (chậm, NGOÀI transaction). Email được chuẩn hoá (bỏ khoảng trắng hai đầu,
    /// chữ thường).
    pub(crate) async fn prepare_new(
        &self,
        tenant: &TenantContext,
        input: NewUser,
        realm: Realm,
    ) -> Result<PreparedUser, Error> {
        let email = autoxide_kernel::unstable::email::normalize(&input.email);
        let name = input.name.trim().to_owned();
        let mut problems = Vec::new();
        problems.extend(check_email_field("email", &input.email));
        problems.extend(check_name(&name));
        if let Some(password) = &input.password {
            let owner = super::PasswordOwner::New { email: &email, name: &name };
            problems.extend(self.password_problem(tenant, "password", password, owner).await?);
        }
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }

        // Hash TRƯỚC khi ghi: không giữ kết nối ghi trong lúc hash (luật dữ liệu).
        let password_hash = match input.password {
            Some(password) => Some(self.passwords.hash(password).await?),
            None => None,
        };
        let now = Timestamp::now();
        let row = UserRow {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            email: email.clone(),
            search_text: search_text(&email, &name),
            name_folded: name_folded(&name),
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
            kind: entity::PERSON.to_owned(),
        };
        Ok(PreparedUser { row })
    }

    /// Ghi người dùng đã chuẩn bị trong `transaction` của bên gọi, kèm event `auth.user_created`; `admin` thì gán
    /// luôn role `admin` trong cùng transaction.
    pub(crate) async fn insert_new_in(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        actor: Actor,
        prepared: PreparedUser,
        admin: bool,
    ) -> Result<User, Error> {
        let row = prepared.row;
        let email = row.email.clone();
        transaction.insert(row.clone()).exec().await.map_err(|error| {
            // Hai request tạo cùng email đồng thời: index unique quyết bên nào thắng.
            if is_unique_violation(&error) { email_taken(&email) } else { error }
        })?;
        if admin {
            crate::role::grant_admin(transaction, tenant, row.id).await?;
        }
        let after = events::CreatedUser::Account(events::CreatedAccount {
            email: row.email.clone(),
            name: row.name.clone(),
            admin,
        });
        let event = events::UserCreated { after };
        self.outbox
            .record(transaction, tenant, actor, events::user_subject(row.id), &event)
            .await?;
        Ok(row.into())
    }
}
