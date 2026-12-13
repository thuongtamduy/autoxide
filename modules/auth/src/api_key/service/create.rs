//! Tạo API key (tách khỏi `service.rs` theo trách nhiệm): kiểm đầu vào, xác nhận lại danh tính người tạo, ghi key.
//!
//! Hai vai tách rời: NGƯỜI TẠO (`creator`, phiên đăng nhập vừa xác nhận lại) và CHỦ KEY (người key hành động thay).
//! Thường là một; key của tài khoản dịch vụ thì chủ key là tài khoản dịch vụ, người tạo là người quản lý nó.

use super::*;
use crate::user::entity::{SERVICE, UserRow};

/// Chủ của key mới: người key hành động thay.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum KeyOwner {
    /// Chính người tạo.
    Creator,
    /// Tài khoản dịch vụ này; người tạo là người quản lý nó.
    ServiceAccount(Uuid),
}

impl ApiKeyService {
    /// Tạo key cho `creator`, với permission nằm trong số permission `creator` đang có.
    pub(crate) async fn create(
        &self,
        tenant: &TenantContext,
        creator: &Principal,
        input: NewApiKey,
    ) -> Result<CreatedApiKey, Error> {
        self.create_replacing(tenant, creator, KeyOwner::Creator, input, None).await
    }

    /// Tạo key cho tài khoản dịch vụ `account`, do `creator` tạo. Cần `auth.service_accounts.manage`, phiên vừa xác nhận
    /// lại (step-up), `creator` bao trùm mọi quyền của tài khoản dịch vụ, và mỗi permission của key là permission cả hai
    /// đang có. Key luôn loại `service` và không rào theo bản ghi.
    pub(crate) async fn create_for_service_account(
        &self,
        tenant: &TenantContext,
        creator: &Principal,
        account: Uuid,
        input: NewApiKey,
    ) -> Result<CreatedApiKey, Error> {
        creator.require(&crate::permissions::SERVICE_ACCOUNTS_MANAGE)?;
        let input = NewApiKey { kind: ActorKind::Service, ..input };
        self.create_replacing(tenant, creator, KeyOwner::ServiceAccount(account), input, None).await
    }

    /// Như [`create`](Self::create); `replacing`: key mới thay key cũ (xoay vòng) — key cũ
    /// hết hạn lúc `until` (hay sớm hơn nếu vốn sớm hơn), trong CÙNG transaction tạo key mới: không
    /// bao giờ có lúc cả hai cùng mất hay key cũ sống mãi.
    pub(in crate::api_key) async fn create_replacing(
        &self,
        tenant: &TenantContext,
        creator: &Principal,
        owner: KeyOwner,
        input: NewApiKey,
        replacing: Option<super::super::rotate::Replacing>,
    ) -> Result<CreatedApiKey, Error> {
        // Tính năng theo gói: khách bị gói giới hạn cần `auth.api_keys`.
        self.roles
            .entitlements()
            .require_feature(tenant.id(), &super::super::API_KEYS_FEATURE)
            .await?;
        if !creator.is_session() {
            return Err(Error::forbidden(
                "auth.api_key_cannot_create_keys",
                "An API key cannot create API keys: a leaked key must not be able to make \
                 more. Sign in with a password to create keys.",
            ));
        }
        // Quyền của chủ key để kẹp permission của key: tài khoản dịch vụ thì quyền (tiềm năng) của nó; người tạo thì
        // chính `creator` (kiểm trong `check`).
        let owner_rights = self.owner_rights(tenant, creator, owner, &input).await?;
        let now = now();
        // Kiểm đầu vào (gom mọi lỗi, kể cả thiếu mật khẩu) TRƯỚC khi kiểm mật khẩu. Xác nhận bằng
        // mã hay passkey thì không cần mật khẩu, nhưng không được gửi cả hai.
        let blank = match (&input.second_factor, input.current_password.trim().is_empty()) {
            (None, _) => FieldError::blank("current_password", &input.current_password),
            (Some(_), true) => None,
            (Some(_), false) => Some(FieldError::new(
                "current_password",
                "conflict",
                "give either the current password or a second factor, not both",
            )),
        };
        let org_id = input.org_id.unwrap_or(root_of(tenant.id()).as_uuid());
        // Hạn và dải IP: lỗi gom cùng các ô khác.
        let mut extra = Vec::new();
        let expires_at = super::super::rules::expiry(input.expires_at, now, self.max_days)
            .map_err(|problem| extra.push(problem))
            .ok();
        let networks = super::super::rules::networks(&input.allowed_ips)
            .map_err(|problems| extra.extend(problems))
            .unwrap_or_default();
        // Bản ghi của key: người tạo phải chia được từng bản ghi với quan hệ đó — không trao cho key
        // thứ mình không có. Lỗi gom cùng các ô khác.
        let records = match &input.records {
            Some(records) => Some(self.records(tenant, creator, records, &mut extra).await?),
            None => None,
        };
        let mut checked =
            self.check(creator, owner_rights.as_ref(), input.name, input.permissions, extra);
        if let Some(problem) = fence_problem(tenant, creator, org_id).await? {
            checked = match checked {
                Ok(_) => Err(Error::validation(vec![problem])),
                Err(error) if error.kind() == ErrorKind::Validation => {
                    let mut problems = error.fields().to_vec();
                    problems.push(problem);
                    Err(Error::validation(problems))
                }
                Err(error) => Err(error),
            };
        }
        let (name, permissions) = match (checked, blank) {
            (Ok(checked), None) => checked,
            (Ok(_), Some(problem)) => return Err(Error::validation(vec![problem])),
            (Err(error), Some(problem)) if error.kind() == ErrorKind::Validation => {
                let mut problems = error.fields().to_vec();
                problems.push(problem);
                return Err(Error::validation(problems));
            }
            (Err(error), _) => return Err(error),
        };
        // `check` đã báo lỗi nếu hạn sai, nên tới đây luôn có hạn.
        let expires_at = expires_at.unwrap_or_else(|| now + Duration::from_days(self.max_days));
        let allowed_ips = super::super::rules::stored(&networks);
        // Key xoay vòng giữ trạng thái của key nó thay; key mới theo cấu hình duyệt của khách.
        let status = match &replacing {
            Some(replacing) => replacing.status,
            None => self.initial_status(tenant, creator).await?,
        };
        // Người tạo: xác nhận lại danh tính, khoá dòng, phiên còn sống. Chủ key: dòng key ghi tên, trần số key.
        let user_id = creator.user_id();
        let owner_id = match owner {
            KeyOwner::Creator => user_id,
            KeyOwner::ServiceAccount(account) => account,
        };
        // Đọc sớm "chưa xác minh email" trước bước xác nhận lại: không tiêu reauth token / nghi thức passkey cho một
        // lần tạo chắc chắn bị từ chối. Lần kiểm quyết định vẫn ở dưới khoá dòng (sau `lock_grant`).
        crate::pending_registration::refuse_pending(tenant, user_id).await?;
        let verified_hash = match &input.second_factor {
            None => {
                let current = &input.current_password;
                Some(self.sessions.check_password(tenant, user_id, current).await?.1)
            }
            Some(Reauth::Totp(code)) => {
                self.mfa.reauthenticate(tenant, user_id, code).await?;
                None
            }
            Some(Reauth::Passkey { ceremony_id, credential }) => {
                self.passkeys.reauthenticate(tenant, user_id, *ceremony_id, credential).await?;
                None
            }
            Some(Reauth::Token(token)) => {
                crate::reauth::consume(tenant, user_id, token).await?;
                None
            }
        };
        let random = token::random_token(KEY_BYTES)?;
        let secret = format!("{API_KEY_PREFIX}{}_{random}", tenant_hex(tenant.id()));
        // Mọi key của một khách cùng phần đầu (ID khách): phần nhận diện là đầu phần ngẫu nhiên.
        let start = random.get(..PREFIX_RANDOM_CHARS).unwrap_or_default();
        let prefix = format!("{API_KEY_PREFIX}…{start}");
        let id = Uuid::now_v7();
        let transaction = tenant.db().begin_write().await?;
        // Mật khẩu vừa kiểm phải còn là mật khẩu hiện tại: đặt lại mật khẩu xen giữa thì không
        // tạo key.
        let verified = verified_hash.as_deref();
        if !crate::session::lock_grant(&transaction, user_id, verified).await? {
            transaction.rollback().await?;
            return Err(crate::user::invalid_credentials());
        }
        // Xác nhận bằng mã / passkey / token xác nhận lại không chốt mật khẩu: phiên tạo key phải còn sống dưới khoá dòng
        // người dùng — đặt lại mật khẩu hay khoá tài khoản chen giữa đã kết thúc phiên (và thu hồi mọi key) thì không tạo.
        // Request đăng nhập luôn mang phiên (`crate::access`); quyền dựng trong tiến trình không mang thì không có gì để kiểm.
        if creator.session_id().is_some()
            && !crate::session::session_live_in(&transaction, creator).await?
        {
            transaction.rollback().await?;
            return Err(crate::token::session_ended());
        }
        // Tài khoản tự đăng ký chưa xác minh email: chưa tạo key — key là cửa vào bền, người đặt mật khẩu có thể không
        // phải chủ hộp thư (như TOTP / passkey). Lần kiểm này là lớp phòng thủ thêm: trạng thái chờ chỉ đi một chiều
        // (đánh dấu lúc tự đăng ký, sau đó chỉ gỡ), lần đọc sớm trước bước xác nhận lại đã chặn tài khoản đang chờ. Thứ
        // chặn cuộc đua với chủ hộp thư nhận lại tài khoản là `lock_grant` (mật khẩu vừa kiểm còn là mật khẩu hiện tại)
        // và `session_live_in` ở trên: `lock_out_in` gỡ mật khẩu và kết thúc mọi phiên dưới cùng khoá dòng.
        if crate::pending_registration::is_pending_in(&transaction, user_id).await? {
            transaction.rollback().await?;
            return Err(crate::pending_registration::verify_email_first());
        }
        // Tài khoản dịch vụ: khoá dòng của nó (sau dòng người tạo — thứ tự khoá chung); bị khoá hay xoá chen giữa thì
        // không tạo key (khoá tài khoản thu hồi mọi key dưới cùng khoá dòng này, nên không có key nào lọt qua).
        if let KeyOwner::ServiceAccount(account) = owner
            && let Err(error) = self
                .recheck_service_account(&transaction, tenant, user_id, account, &permissions)
                .await
        {
            transaction.rollback().await?;
            return Err(error);
        }
        // Trần số key đếm trong transaction, sau khoá dòng người dùng (`lock_grant`): các lần tạo key của cùng người nối
        // đuôi nhau, không cùng thấy "còn một chỗ".
        if at_key_limit(&transaction, owner_id, replacing.as_ref()).await? {
            transaction.rollback().await?;
            return Err(Error::conflict(
                "auth.api_key_limit",
                "You already have {limit} API keys. Revoke keys you no longer use first.",
            )
            .with_param("limit", MAX_KEYS_PER_USER));
        }
        let tenant_key = TenantKey::new(tenant.id());
        transaction
            .insert(KeyRow {
                id,
                tenant_id: tenant_key,
                user_id: owner_id,
                name: name.clone(),
                prefix: prefix.clone(),
                key_hash: token::sha256(&secret),
                expires_at: Some(expires_at),
                allowed_ips: allowed_ips.clone(),
                rotated_from: replacing.as_ref().map(|replacing| replacing.id),
                org_id: Some(org_id),
                last_used_at: None,
                created_at: now,
                kind: input.kind.key_name().to_owned(),
                status: status.to_owned(),
                approved_by: None,
                approved_at: None,
                records_only: input.records.is_some(),
            })
            .exec()
            .await?;
        if let Some(records) = &records {
            let shares = self.shares.as_ref().ok_or_else(|| {
                Error::internal("API key records need the kernel's share service")
            })?;
            shares
                .grant_to_key(&transaction, tenant, id, creator, records, Some(expires_at))
                .await?;
        }
        if let Some(replacing) = &replacing {
            super::super::rotate::retire(&transaction, tenant, owner_id, replacing).await?;
        }
        for permission in &permissions {
            transaction
                .insert(KeyPermissionRow {
                    id: Uuid::now_v7(),
                    tenant_id: tenant_key,
                    api_key_id: id,
                    permission: permission.clone(),
                })
                .exec()
                .await?;
        }
        let after = events::IssuedApiKey {
            key: events::ApiKeySnapshot {
                user_id: owner_id,
                org_id: Some(org_id),
                name: name.clone(),
                prefix: prefix.clone(),
            },
            permissions: permissions.clone(),
            expires_at,
            allowed_ips: allowed_ips.clone(),
            kind: input.kind.key_name().to_owned(),
            rotated_from: replacing.as_ref().map(|replacing| replacing.id),
            status: status.to_owned(),
            records: input
                .records
                .iter()
                .flatten()
                .map(|(kind, record, relation)| events::ApiKeyRecord {
                    kind: kind.clone(),
                    id: *record,
                    relation: relation.clone(),
                })
                .collect(),
        };
        let event = events::ApiKeyCreated { after };
        self.outbox
            .record(&transaction, tenant, Actor::from(creator), key_subject(id), &event)
            .await?;
        transaction.commit().await?;
        tracing::info!(user_id = %owner_id, created_by = %user_id, api_key_id = %id, "API key created");
        let key = ApiKey {
            id,
            user_id: owner_id,
            name,
            prefix,
            permissions,
            org_id,
            expires_at: Some(expires_at),
            allowed_ips: networks.iter().map(ToString::to_string).collect(),
            rotated_from: replacing.as_ref().map(|replacing| replacing.id),
            status: status.to_owned(),
            approved_by: None,
            approved_at: None,
            last_used_at: None,
            created_at: now,
            kind: input.kind,
            records_only: input.records.is_some(),
        };
        Ok(CreatedApiKey { key, secret })
    }

    /// Bản ghi của key "chỉ bản ghi đã chọn", đã kiểm với quyền của `creator`: `None` khi không chọn
    /// bản ghi nào; lỗi của từng bản ghi thêm vào `problems` (ô `records[<vị trí>]`).
    async fn records(
        &self,
        tenant: &TenantContext,
        creator: &Principal,
        records: &[(String, Uuid, String)],
        problems: &mut Vec<FieldError>,
    ) -> Result<autoxide_kernel::unstable::access::KeyShares, Error> {
        if records.len() > MAX_RECORDS {
            problems.push(
                FieldError::new("records", "too_many", "must list at most {max} records")
                    .with_param("max", MAX_RECORDS),
            );
            return Ok(Default::default());
        }
        // Không có dịch vụ chia sẻ thì không tạo được key rào theo bản ghi (không bao giờ mở rào).
        let Some(shares) = &self.shares else {
            return Err(Error::internal("API key records need the kernel's share service"));
        };
        match shares.prepare_for_key(tenant, creator, records).await {
            Ok(prepared) => Ok(prepared),
            Err(error) if error.kind() == ErrorKind::Validation => {
                problems.extend(error.fields().iter().cloned());
                Ok(Default::default())
            }
            Err(error) => Err(error),
        }
    }

    /// Kiểm dữ liệu vào; báo mọi trường sai cùng lúc.
    fn check(
        &self,
        creator: &Principal,
        owner: Option<&Principal>,
        name: String,
        permissions: Vec<String>,
        extra: Vec<FieldError>,
    ) -> Result<(String, Vec<String>), Error> {
        let name = name.trim().to_owned();
        let mut problems = Vec::new();
        if !(1..=NAME_MAX_LENGTH).contains(&name.chars().count()) {
            problems.push(
                FieldError::new(
                    "name",
                    "length",
                    "must be between 1 and {name_max_length} characters long",
                )
                .with_param("name_max_length", NAME_MAX_LENGTH),
            );
        }
        if !(1..=MAX_PERMISSIONS).contains(&permissions.len()) {
            problems.push(
                FieldError::new(
                    "permissions",
                    "length",
                    "must list between 1 and {max_permissions} permissions",
                )
                .with_param("max_permissions", MAX_PERMISSIONS),
            );
        }
        for (index, permission) in permissions.iter().enumerate() {
            let field = format!("permissions[{index}]");
            if !self.roles.catalog().contains(permission) {
                problems.push(FieldError::new(
                    field,
                    "unknown",
                    "is not a permission of this system (list the valid ones with GET /api/v1/auth/permissions)",
                ));
            } else if !creator.allows(permission) {
                problems.push(FieldError::new(
                    field,
                    "not_granted",
                    "you do not have this permission, so a key of yours cannot have it",
                ));
            } else if owner.is_some_and(|owner| !owner.allows(permission)) {
                problems.push(FieldError::new(
                    field,
                    "not_granted",
                    "the service account does not have this permission (give it a role first), so its key cannot have it",
                ));
            }
        }
        problems.extend(extra);
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        let permissions: BTreeSet<String> = permissions.into_iter().collect();
        Ok((name, permissions.into_iter().collect()))
    }
}

/// Người dùng `user_id` đã đủ trần số key chưa (đọc trong `transaction`). Tính key còn dùng được: dạng hiện hành
/// (`rules::current`: dòng dạng cũ không còn xác thực được) và chưa hết hạn. Xoay vòng (`replacing`) trừ đúng key bị thay
/// (nó sắp hết hạn); key đã bị thay trước đó mà còn hạn vẫn tính, nên xoay nối tiếp không vượt trần.
async fn at_key_limit(
    transaction: &TenantTx,
    user_id: Uuid,
    replacing: Option<&super::super::rotate::Replacing>,
) -> Result<bool, Error> {
    let mut usable = transaction
        .find::<KeyRow>()
        .filter(KeyRow::USER_ID.eq(user_id))
        .filter(super::super::rules::current())
        .filter(
            Cond::any().with(KeyRow::EXPIRES_AT.is_null()).with(KeyRow::EXPIRES_AT.gt(Some(now()))),
        );
    if let Some(replacing) = replacing {
        usable = usable.filter(KeyRow::ID.ne(replacing.id));
    }
    Ok(usable.count().await? >= MAX_KEYS_PER_USER)
}

/// Lỗi của ô `org_id` khi tạo key gắn nút: nút phải có trong cây của khách và người tạo phải làm
/// việc ở đó (một grant bất kỳ phủ nút). Nút gốc luôn được.
async fn fence_problem(
    tenant: &TenantContext,
    creator: &Principal,
    org_id: Uuid,
) -> Result<Option<FieldError>, Error> {
    let org = OrgId::from_uuid(org_id);
    if org == root_of(tenant.id()) {
        return Ok(None);
    }
    let read = &tenant.db().read();
    if OrgTree::ancestors(read, tenant.id(), org).await?.is_empty() {
        return Ok(Some(FieldError::new(
            "org_id",
            "unknown",
            "is not an organization unit of this tenant",
        )));
    }
    if !creator.reaches(read, org).await? {
        return Ok(Some(FieldError::new(
            "org_id",
            "out_of_scope",
            "must be a unit you work in (one of your roles covers it)",
        )));
    }
    Ok(None)
}

impl ApiKeyService {
    /// Quyền của chủ key khi chủ key không phải người tạo (`None`: người tạo là chủ key). Kiểm trước mọi việc nặng:
    /// người thật không tạo key loại `service` (dành cho tài khoản dịch vụ); key của tài khoản dịch vụ cần phiên vừa xác
    /// nhận lại, tài khoản dịch vụ có thật, người tạo bao trùm mọi quyền của nó, và không rào theo bản ghi.
    async fn owner_rights(
        &self,
        tenant: &TenantContext,
        creator: &Principal,
        owner: KeyOwner,
        input: &NewApiKey,
    ) -> Result<Option<Principal>, Error> {
        let KeyOwner::ServiceAccount(account) = owner else {
            if input.kind == ActorKind::Service {
                return Err(kind_reserved());
            }
            return Ok(None);
        };
        // Trao một credential sống lâu cho danh tính không người: như trao quyền, phiên bị lấy cắp không tự làm được.
        creator.require_fresh(&crate::permissions::SERVICE_ACCOUNTS_MANAGE)?;
        let latest = tenant.db().read_latest();
        let found = latest
            .find::<UserRow>()
            .filter(UserRow::ID.eq(account))
            .filter(UserRow::KIND.eq(SERVICE.to_owned()))
            .exists()
            .await?;
        if !found {
            return Err(crate::service_account::not_found(account));
        }
        // Không trao cho key của tài khoản dịch vụ thứ người tạo không có — kể cả qua role tài khoản đó được gán sau.
        self.roles.require_covers(tenant, creator, account).await?;
        if input.records.is_some() {
            return Err(Error::validation(vec![FieldError::new(
                "records",
                "not_allowed",
                "a key of a service account cannot be limited to records; limit it with permissions and `org_id`",
            )]));
        }
        Ok(Some(self.roles.principal(tenant, account).await?))
    }
}

impl ApiKeyService {
    /// Kiểm lại dưới khoá, trong `transaction` (dòng người tạo `creator` đã khoá bởi `lock_grant`): khoá dòng tài khoản
    /// dịch vụ `account` (nối đuôi với mọi lần gán role cho nó, khoá hay xoá nó), rồi role toàn quyền (thứ tự khoá
    /// chung), rồi so bằng quyền LÂU DÀI của người tạo — không phải quyền của phiên: role đang kích hoạt tạm hay
    /// membership có điều kiện (IP, giờ) không được biến thành key sống tới một năm mà không còn dính gì tới người tạo.
    async fn recheck_service_account(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        creator: Uuid,
        account: Uuid,
        permissions: &[String],
    ) -> Result<(), Error> {
        lock_service_account(transaction, account).await?;
        crate::role::lock_admin_roles(transaction).await?;
        // Membership có điều kiện: quyền lâu dài coi điều kiện như thoả, nên không đủ để biết người tạo có quyền đó ở
        // mọi nơi, mọi lúc như key sẽ có. Từ chối (như tự cấp role với điều kiện, `own_conditions`).
        let conditioned = transaction
            .find::<crate::role::entity::UserRoleRow>()
            .filter(crate::role::entity::UserRoleRow::USER_ID.eq(creator))
            .filter(crate::role::entity::UserRoleRow::CONDITIONS.is_not_null())
            .exists()
            .await?;
        if conditioned {
            return Err(Error::forbidden(
                "auth.service_account_key_conditions",
                "Some of your memberships only apply from some IP ranges or at some hours, so you cannot give a \
                 service account a key that works everywhere at any time. Ask someone without such limits.",
            ));
        }
        let lasting = self.roles.lasting_principal_on(transaction, tenant, creator).await?;
        let target = self.roles.principal_on(transaction, tenant, account).await?;
        // Trao cho key (cấp): không coi permission ngoài rào là có.
        let give = crate::role::Reach::Give;
        if !crate::role::covers_all(
            transaction,
            tenant,
            self.roles.catalog(),
            &lasting,
            &target,
            give,
        )
        .await?
        {
            return Err(crate::role::target_has_more_permissions());
        }
        let problems: Vec<FieldError> = permissions
            .iter()
            .filter(|permission| !lasting.allows(permission) || !target.allows(permission))
            .map(|permission| {
                FieldError::new(
                    "permissions",
                    "not_granted",
                    "`{permission}` is not held lastingly by both you and the service account (a role you activated \
                     for a while does not count), so the key cannot have it",
                )
                .with_param("permission", permission)
            })
            .collect();
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        Ok(())
    }
}

/// Khoá dòng tài khoản dịch vụ `account` trong `transaction`: lỗi khi nó không còn hay đã bị khoá.
async fn lock_service_account(transaction: &TenantTx, account: Uuid) -> Result<(), Error> {
    let row = transaction
        .find::<UserRow>()
        .filter(UserRow::ID.eq(account))
        .filter(UserRow::KIND.eq(SERVICE.to_owned()))
        .for_update()
        .one()
        .await?
        .ok_or_else(|| crate::service_account::not_found(account))?;
    if row.disabled_at.is_some() {
        return Err(crate::user::user_disabled());
    }
    Ok(())
}

/// Người thật xin key loại `service`: loại này dành cho key của tài khoản dịch vụ.
fn kind_reserved() -> Error {
    Error::new(
        ErrorKind::Validation,
        "auth.api_key_kind_reserved",
        "The key kind `service` is only for keys of service accounts. Use `human` or `agent` for your own key, or \
         create a service account (POST /api/v1/auth/service-accounts) and give it a key.",
    )
    .with_field(FieldError::new(
        "kind",
        "reserved",
        "`service` is only for keys of service accounts; create those under /api/v1/auth/service-accounts",
    ))
}
