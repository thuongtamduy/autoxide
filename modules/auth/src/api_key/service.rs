//! Service của API key: tạo, liệt kê, thu hồi, và xác thực request mang API key.
//!
//! Quyền thật của một key = permission ghi trên key ∩ permission HIỆN TẠI của chủ
//! key. Chủ key mất một quyền (đổi role) thì key mất theo ngay; chủ key bị khoá thì
//! key không dùng được.

use autoxide_kernel::time::{Duration, Timestamp};
use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use autoxide_kernel::access::ActorKind;
use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Cond, Handle, Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::{Error, ErrorKind, FieldError};
use autoxide_kernel::unstable::access::Credential;
use uuid::Uuid;

use super::entity::{KeyPermissionRow, KeyRow};
use crate::events;
use crate::role::RoleService;
use crate::token;
use autoxide_kernel::event::{Actor, Change, Outbox};
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext, TenantId, root_of};
use autoxide_kernel::unstable::tenancy::DEFAULT_TENANT;
use uuid::fmt::Simple;

/// Mọi API key bắt đầu bằng chuỗi này: nhìn là biết đây là API key (không phải access
/// token), và công cụ quét secret nhận ra được khi key lỡ bị commit.
///
/// Dạng key: `axk1_<ID khách: 32 chữ hex thường>_<phần ngẫu nhiên>` — khách đọc
/// được theo độ dài cố định để chọn database TRƯỚC khi tra bản băm (phần ngẫu nhiên là base64url,
/// có thể chứa `_`, nên không tách theo `_`). Key cấp trước khi có đa khách có dạng `axk_<phần ngẫu nhiên>`
/// ([`LEGACY_API_KEY_PREFIX`]) và thuộc khách mặc định.
pub(crate) const API_KEY_PREFIX: &str = "axk1_";
/// Tiền tố của key cấp trước khi có đa khách (không mang khách).
pub(crate) const LEGACY_API_KEY_PREFIX: &str = "axk_";

/// Số byte ngẫu nhiên của một key: 256 bit.
const KEY_BYTES: usize = 32;
/// Số ký tự đầu của phần ngẫu nhiên được lưu và hiện ra để nhận diện key (sau `axk1_…`).
const PREFIX_RANDOM_CHARS: usize = 8;
const NAME_MAX_LENGTH: usize = 100;
const MAX_PERMISSIONS: usize = 200;
/// Số bản ghi tối đa của một key "chỉ bản ghi đã chọn".
const MAX_RECORDS: usize = 100;
/// Số key tối đa của một người dùng.
const MAX_KEYS_PER_USER: i64 = 100;
/// Ghi `last_used_at` nhiều nhất một lần mỗi chừng này giây cho mỗi key: biết key còn
/// được dùng mà không biến mỗi request thành một lần ghi.
const LAST_USED_RESOLUTION_SECONDS: i64 = 60;

/// Một API key (không có phần bí mật).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ApiKey {
    pub id: Uuid,
    /// Chủ của key.
    pub user_id: Uuid,
    pub name: String,
    /// Vài ký tự đầu của key, để nhận diện.
    pub prefix: String,
    /// Theo thứ tự tên.
    pub permissions: Vec<String>,
    /// Nút của hàng rào: key chỉ có quyền trong nhánh này; nút gốc = không rào.
    pub org_id: Uuid,
    /// Mọi key mới đều có hạn; `None` chỉ còn ở dữ liệu không qua nâng cấp.
    pub expires_at: Option<Timestamp>,
    /// Dải IP được gọi, dạng CIDR; rỗng: mọi địa chỉ.
    pub allowed_ips: Vec<String>,
    /// Key này thay key nào khi xoay vòng.
    pub rotated_from: Option<Uuid>,
    /// `active` hay `pending` (chờ quản trị duyệt).
    pub status: String,
    pub approved_by: Option<Uuid>,
    pub approved_at: Option<Timestamp>,
    pub last_used_at: Option<Timestamp>,
    pub created_at: Timestamp,
    /// `Human`, `Agent` hay `Service`.
    pub kind: ActorKind,
    /// Key chỉ với tới bản ghi đã chọn.
    pub records_only: bool,
}

/// Key vừa tạo, kèm phần bí mật — chỉ có ở lúc tạo.
#[derive(Debug, Clone)]
pub(crate) struct CreatedApiKey {
    pub key: ApiKey,
    pub secret: String,
}

#[derive(Debug, Clone)]
pub(crate) struct NewApiKey {
    pub name: String,
    /// `Human` (mặc định), `Agent` hay `Service`.
    pub kind: ActorKind,
    pub permissions: Vec<String>,
    /// Nút của hàng rào; `None`: nút gốc (không rào). Phải là nút người tạo làm việc ở đó.
    pub org_id: Option<Uuid>,
    /// `None`: hạn dài nhất cho phép (`AUTOXIDE_AUTH_API_KEY_MAX_DAYS`).
    pub expires_at: Option<Timestamp>,
    /// Dải IP được gọi (`203.0.113.0/24`, một địa chỉ); rỗng: mọi địa chỉ.
    pub allowed_ips: Vec<String>,
    /// Mật khẩu hiện tại của người tạo: access token bị lộ không đủ để tạo key sống lâu
    /// hơn nó. Rỗng khi xác nhận bằng `second_factor`.
    pub current_password: String,
    /// Xác nhận lại bằng mã TOTP hay passkey thay cho mật khẩu.
    pub second_factor: Option<Reauth>,
    /// Key chỉ bản ghi đã chọn: bản ghi key được với tới, `(loại, ID, quan hệ)`; `None`: key không rào
    /// theo bản ghi. `Some` rỗng (xoay vòng key mà mọi bản ghi đã bị thu hồi) vẫn là key rào: không thấy gì.
    pub records: Option<Vec<(String, Uuid, String)>>,
}

/// Cách xác nhận lại không dùng mật khẩu.
#[derive(Debug, Clone)]
pub(crate) enum Reauth {
    /// Mã 6 số của ứng dụng xác thực (đã bật TOTP).
    Totp(String),
    /// Câu trả lời của passkey cho nghi thức `ceremony_id` (từ `POST /login/passkey/options`).
    Passkey { ceremony_id: Uuid, credential: serde_json::Value },
    /// Token xác nhận lại từ `POST /me/reauth`.
    Token(String),
}

pub(crate) struct ApiKeyService {
    pub(super) roles: Arc<RoleService>,
    sessions: Arc<crate::session::SessionService>,
    pub(super) outbox: Outbox,
    mfa: Arc<crate::mfa::MfaService>,
    passkeys: Arc<crate::passkey::PasskeyService>,
    /// Hạn dài nhất của key, theo ngày (`AUTOXIDE_AUTH_API_KEY_MAX_DAYS`).
    max_days: i64,
    /// Cấu hình theo khách (`auth.api_keys.require_approval`); `None`: không cần duyệt.
    pub(super) settings: Option<Arc<dyn autoxide_kernel::tenancy::TenantSettings>>,
    /// Chia sẻ bản ghi của kernel: bản ghi của key "chỉ bản ghi đã chọn"; `None`: không chọn được.
    pub(super) shares: Option<Arc<autoxide_kernel::unstable::access::Shares>>,
}

/// Mặc định của `AUTOXIDE_AUTH_API_KEY_MAX_DAYS`.
const DEFAULT_MAX_DAYS: i64 = 365;

impl ApiKeyService {
    pub(crate) fn new(
        roles: Arc<RoleService>,
        sessions: Arc<crate::session::SessionService>,
        outbox: Outbox,
        mfa: Arc<crate::mfa::MfaService>,
        passkeys: Arc<crate::passkey::PasskeyService>,
    ) -> Self {
        ApiKeyService {
            roles,
            sessions,
            outbox,
            mfa,
            passkeys,
            max_days: DEFAULT_MAX_DAYS,
            settings: None,
            shares: None,
        }
    }

    /// Đọc cấu hình theo khách (duyệt key).
    pub(crate) fn with_settings(
        mut self,
        settings: Arc<dyn autoxide_kernel::tenancy::TenantSettings>,
    ) -> Self {
        self.settings = Some(settings);
        self
    }

    /// Chia sẻ bản ghi của kernel, để tạo key "chỉ bản ghi đã chọn".
    pub(crate) fn with_shares(
        mut self,
        shares: Arc<autoxide_kernel::unstable::access::Shares>,
    ) -> Self {
        self.shares = Some(shares);
        self
    }

    /// Hạn dài nhất của key mới, theo ngày.
    pub(crate) fn with_max_days(mut self, days: i64) -> Self {
        self.max_days = days;
        self
    }

    /// Tạo key cho `creator`, với permission nằm trong số permission `creator` đang có.
    pub(crate) async fn create(
        &self,
        tenant: &TenantContext,
        creator: &Principal,
        input: NewApiKey,
    ) -> Result<CreatedApiKey, Error> {
        self.create_replacing(tenant, creator, input, None).await
    }

    /// Như [`create`](Self::create); `replacing`: key mới thay key cũ (xoay vòng) — key cũ
    /// hết hạn lúc `until` (hay sớm hơn nếu vốn sớm hơn), trong CÙNG transaction tạo key mới: không
    /// bao giờ có lúc cả hai cùng mất hay key cũ sống mãi.
    pub(super) async fn create_replacing(
        &self,
        tenant: &TenantContext,
        creator: &Principal,
        input: NewApiKey,
        replacing: Option<super::rotate::Replacing>,
    ) -> Result<CreatedApiKey, Error> {
        // Tính năng theo gói: khách bị gói giới hạn cần `auth.api_keys`.
        self.roles.entitlements().require_feature(tenant.id(), &super::API_KEYS_FEATURE).await?;
        if !creator.is_session() {
            return Err(Error::forbidden(
                "auth.api_key_cannot_create_keys",
                "An API key cannot create API keys: a leaked key must not be able to make \
                 more. Sign in with a password to create keys.",
            ));
        }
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
        let expires_at = super::rules::expiry(input.expires_at, now, self.max_days)
            .map_err(|problem| extra.push(problem))
            .ok();
        let networks = super::rules::networks(&input.allowed_ips)
            .map_err(|problems| extra.extend(problems))
            .unwrap_or_default();
        // Bản ghi của key: người tạo phải chia được từng bản ghi với quan hệ đó — không trao cho key
        // thứ mình không có. Lỗi gom cùng các ô khác.
        let records = match &input.records {
            Some(records) => Some(self.records(tenant, creator, records, &mut extra).await?),
            None => None,
        };
        let mut checked = self.check(creator, input.name, input.permissions, extra);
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
        let allowed_ips = super::rules::stored(&networks);
        // Key xoay vòng giữ trạng thái của key nó thay; key mới theo cấu hình duyệt của khách.
        let status = match &replacing {
            Some(replacing) => replacing.status,
            None => self.initial_status(tenant, creator).await?,
        };
        let user_id = creator.user_id();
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
        let existing =
            tenant.db().read().find::<KeyRow>().filter(KeyRow::USER_ID.eq(user_id)).count().await?;
        // Xoay vòng không thêm key lâu dài: key cũ sắp hết hạn, nên không tính vào trần.
        if existing >= MAX_KEYS_PER_USER && replacing.is_none() {
            return Err(Error::conflict(
                "auth.api_key_limit",
                "You already have {limit} API keys. Revoke keys you no longer use first.",
            )
            .with_param("limit", MAX_KEYS_PER_USER));
        }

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
        let tenant_key = TenantKey::new(tenant.id());
        transaction
            .insert(KeyRow {
                id,
                tenant_id: tenant_key,
                user_id,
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
            super::rotate::retire(&transaction, tenant, user_id, replacing).await?;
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
                user_id,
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
        tracing::info!(user_id = %user_id, api_key_id = %id, "API key created");
        let key = ApiKey {
            id,
            user_id,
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

    /// Thu hồi key `id` của bất kỳ ai. Cần `auth.api_keys.manage`; event ghi người thu hồi.
    pub(crate) async fn revoke_any(
        &self,
        tenant: &TenantContext,
        caller: &Principal,
        id: Uuid,
    ) -> Result<(), Error> {
        caller.require(&crate::permissions::API_KEYS_MANAGE)?;
        // Key của người khác: bên gọi phải có mọi permission chủ key có (như khoá, xoá tài khoản), không thì
        // người quản lý key quyền thấp tắt được key của người quyền cao hơn (UT-2). Không thấy key: 404 như cũ.
        let owner = tenant
            .db()
            .read()
            .find::<KeyRow>()
            .filter(KeyRow::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| api_key_not_found(id))?
            .user_id;
        // Chỉ bỏ qua kiểm khi chính chủ gọi bằng phiên đăng nhập. API key hay token OAuth mang
        // `auth.api_keys.manage` cũng phải bao trùm quyền của chủ key đích — kể cả key khác của cùng chủ, như
        // `DELETE /api-keys/{id}`.
        if !(caller.is_session() && owner == caller.user_id()) {
            self.require_covers_owner(tenant, caller, owner).await?;
        }
        self.revoke_where(tenant, caller, id, None).await
    }

    /// `require_covers` với chủ key `owner`. Chủ key không phải nhân sự (người dùng cuối): không có gì để so — quyền
    /// `auth.api_keys.manage` là đủ (`require_covers` chỉ nhận nhân sự và trả `auth.user_not_found` với người khác).
    async fn require_covers_owner(
        &self,
        tenant: &TenantContext,
        caller: &Principal,
        owner: Uuid,
    ) -> Result<(), Error> {
        use crate::user::entity::UserRow;
        let staff = tenant
            .db()
            .read()
            .find::<UserRow>()
            .filter(UserRow::ID.eq(owner))
            .filter(UserRow::REALM.eq("staff".to_owned()))
            .exists()
            .await?;
        if staff {
            self.roles.require_covers(tenant, caller, owner).await?;
        }
        Ok(())
    }

    /// Thu hồi (xoá) key `id` của bên gọi. Key thôi dùng được ngay.
    pub(crate) async fn revoke(
        &self,
        tenant: &TenantContext,
        caller: &Principal,
        id: Uuid,
    ) -> Result<(), Error> {
        // Gọi bằng API key: chỉ thu hồi được chính key đó (key lộ tự tắt được), không thu hồi key khác của cùng chủ —
        // key quyền tối thiểu không được tắt key quyền cao hơn (UT-2). Key khác: 404 như key không có.
        // Token OAuth (hay loại credential khác): không thu hồi key nào — client làm thay người dùng không quản lý
        // credential của họ. 404 như key không có, không lộ key nào tồn tại.
        match caller.credential() {
            Credential::Session => {}
            Credential::ApiKey(own) if own == id => {}
            _ => return Err(api_key_not_found(id)),
        }
        self.revoke_where(tenant, caller, id, Some(caller.user_id())).await
    }

    /// Thu hồi key `id`; `owner`: chỉ khi key là của người này.
    async fn revoke_where(
        &self,
        tenant: &TenantContext,
        caller: &Principal,
        id: Uuid,
        owner: Option<Uuid>,
    ) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        let mut find = transaction.find::<KeyRow>().filter(KeyRow::ID.eq(id));
        if let Some(owner) = owner {
            find = find.filter(KeyRow::USER_ID.eq(owner));
        }
        let row = find.one().await?.ok_or_else(|| api_key_not_found(id))?;
        let user_id = row.user_id;
        delete_key(&transaction, tenant, id).await?;
        let before = events::ApiKeySnapshot {
            user_id,
            org_id: row.org_id,
            name: row.name.clone(),
            prefix: row.prefix.clone(),
        };
        let event = events::ApiKeyRevoked(Change::deleted(before));
        self.outbox
            .record(&transaction, tenant, Actor::from(caller), key_subject(id), &event)
            .await?;
        transaction.commit().await?;
        tracing::info!(user_id = %user_id, api_key_id = %id, "API key revoked");
        Ok(())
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

    /// Bên gọi của một request mang API key `secret`, tra ở khách `tenant` — khách ghi trong key
    /// ([`tenant_of`]). Bản băm là của cả key, nên ghép ID khách khác vào phần ngẫu nhiên của key
    /// này thì không khớp dòng nào.
    pub(crate) async fn authenticate(
        &self,
        tenant: &TenantContext,
        secret: &str,
        facts: &crate::role::conditions::RequestFacts,
    ) -> Result<Principal, Error> {
        let now = now();
        let read = tenant.db().read();
        // Key và permission của nó trong MỘT câu (đường nóng của mọi request bằng API key): mỗi dòng là dòng key kèm
        // một permission (LEFT JOIN: key không có permission nào vẫn ra một dòng, cột permission NULL). Trước đây là
        // hai câu — trên Postgres mỗi câu thêm một vòng mạng. Số dòng ≤ số permission tối đa của một key.
        let rows = read
            .find::<KeyRow>()
            .filter(KeyRow::KEY_HASH.eq(token::sha256(secret)))
            .left_join(KeyRow::ID.eq_col(KeyPermissionRow::API_KEY_ID))
            .with((KeyPermissionRow::PERMISSION.left_joined(),))
            .all()
            .await?;
        let Some((row, _)) = rows.first() else {
            return Err(invalid_api_key());
        };
        let row = row.clone();
        // `key_hash` duy nhất trong một khách (index `auth_api_key_hash_unique`, `(tenant_id, key_hash)`) và câu đã
        // lọc theo khách: mọi dòng là của cùng một key.
        let granted: Vec<String> =
            rows.into_iter().filter_map(|(_, (permission,))| permission).collect();
        if row.status == super::approval::PENDING {
            return Err(super::approval::pending());
        }
        if row.expires_at.is_some_and(|expires_at| expires_at <= now) {
            return Err(Error::unauthenticated(
                "auth.api_key_expired",
                "This API key has expired. Create a new one.",
            ));
        }
        let (user, owner) =
            // Điều kiện membership của chủ key cũng áp cho key: không là đường vòng.
            self.roles
                .user_principal_at(tenant, row.user_id, facts)
                .await?
                .ok_or_else(invalid_api_key)?;
        if !user.is_active() {
            return Err(crate::user::user_disabled());
        }
        // Quyền của key = permission của key ∩ quyền hiện tại của chủ key, giữ nguyên nút và độ
        // sâu của chủ key; key gắn nút thì thêm hàng rào ở nút đó.
        let mut principal = owner
            .only(granted.iter().map(String::as_str))
            .via_api_key(row.id)
            .with_actor_kind(ActorKind::of_key(&row.kind));
        if let Some(org) = row.org_id {
            principal = principal.with_fence(OrgId::from_uuid(org));
        }
        // Key chỉ bản ghi đã chọn: mọi loại bản ghi chia sẻ được chỉ còn bản ghi chia cho key.
        if row.records_only {
            // Không có dịch vụ chia sẻ thì từ chối key, không bao giờ mở rào.
            let shares = self.shares.as_ref().ok_or_else(|| {
                Error::internal("an API key for selected records needs the kernel's share service")
            })?;
            principal = principal.with_record_fence(shares.shared_permissions());
        }
        // Kernel kiểm địa chỉ của request với các dải này cho mọi endpoint.
        principal = principal.with_networks(super::rules::parse_stored(row.allowed_ips.as_deref()));
        self.touch(tenant, &row, now).await;
        Ok(principal)
    }

    /// Ghi lần dùng gần nhất, nhiều nhất một lần mỗi phút. Hỏng thì chỉ ghi log: không
    /// từ chối một request hợp lệ vì một dòng thống kê.
    async fn touch(&self, tenant: &TenantContext, row: &KeyRow, now: Timestamp) {
        let stale = now - Duration::from_secs(LAST_USED_RESOLUTION_SECONDS);
        if row.last_used_at.is_some_and(|last| last > stale) {
            return;
        }
        // Điều kiện lặp lại trong câu UPDATE: nhiều request đồng thời chỉ một bên ghi.
        let result = async {
            let transaction = tenant.db().begin_write().await?;
            transaction
                .update::<KeyRow>()
                .set(KeyRow::LAST_USED_AT, Some(now))
                .filter(KeyRow::ID.eq(row.id))
                .filter(
                    Cond::any()
                        .with(KeyRow::LAST_USED_AT.is_null())
                        .with(KeyRow::LAST_USED_AT.lte(Some(stale))),
                )
                .exec()
                .await?;
            transaction.commit().await
        }
        .await;
        if let Err(error) = result {
            tracing::warn!(api_key_id = %row.id, error = %error, "cannot record API key use");
        }
    }

    /// Kiểm dữ liệu vào; báo mọi trường sai cùng lúc.
    fn check(
        &self,
        creator: &Principal,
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

pub(super) fn api_key_not_found(id: Uuid) -> Error {
    Error::not_found("auth.api_key_not_found", "You have no API key with id `{id}`.")
        .with_param("id", id)
}

/// Permission của từng key trong `key_ids`, một câu truy vấn cho cả danh sách, sắp theo tên permission.
pub(super) async fn permissions_of<H: Handle<Access = autoxide_kernel::db::InTenant>>(
    handle: &H,
    key_ids: impl IntoIterator<Item = Uuid>,
) -> Result<HashMap<Uuid, Vec<String>>, Error> {
    let rows = handle
        .find::<KeyPermissionRow>()
        .filter(KeyPermissionRow::API_KEY_ID.is_in(key_ids))
        .order_asc(KeyPermissionRow::PERMISSION)
        .all()
        .await?;
    let mut by_key: HashMap<Uuid, Vec<String>> = HashMap::new();
    for row in rows {
        by_key.entry(row.api_key_id).or_default().push(row.permission);
    }
    Ok(by_key)
}

pub(super) fn to_api_key(row: KeyRow, permissions: Vec<String>) -> ApiKey {
    ApiKey {
        id: row.id,
        user_id: row.user_id,
        name: row.name,
        prefix: row.prefix,
        permissions,
        org_id: row.org_id.unwrap_or(row.tenant_id.as_uuid()),
        expires_at: row.expires_at,
        allowed_ips: super::rules::parse_stored(row.allowed_ips.as_deref())
            .iter()
            .map(ToString::to_string)
            .collect(),
        rotated_from: row.rotated_from,
        status: row.status,
        approved_by: row.approved_by,
        approved_at: row.approved_at,
        last_used_at: row.last_used_at,
        created_at: row.created_at,
        kind: ActorKind::of_key(&row.kind),
        records_only: row.records_only,
    }
}

/// Loại API key: đọc / ghi cột `kind` (`human`, `agent`, `service`).
pub(crate) trait KeyKind {
    fn of_key(raw: &str) -> Self;
    fn key_name(self) -> &'static str;
}

impl KeyKind for ActorKind {
    fn of_key(raw: &str) -> Self {
        match raw {
            "agent" => ActorKind::Agent,
            "service" => ActorKind::Service,
            _ => ActorKind::Human,
        }
    }

    fn key_name(self) -> &'static str {
        match self {
            ActorKind::Agent => "agent",
            ActorKind::Service => "service",
            // A key is only ever human, agent or service; the other kinds never come from a key. Listed one by one
            // (no `_`) so a new kind of caller breaks this match instead of being stored as "human".
            ActorKind::Human
            | ActorKind::System
            | ActorKind::Support
            | ActorKind::App
            | ActorKind::Scim => "human",
        }
    }
}

/// Chủ thể (subject) của event về API key `id`.
fn key_subject(id: Uuid) -> Option<String> {
    Some(format!("auth.api_key:{id}"))
}

/// ID khách dạng 32 chữ hex thường, như trong key.
fn tenant_hex(tenant: TenantId) -> Simple {
    tenant.as_uuid().simple()
}

/// Khách ghi trong chuỗi `token` nếu nó là API key: `Ok(None)` khi không phải API key (vd access
/// token); key cũ `axk_…` thuộc khách mặc định; key `axk1_…` sai dạng → `auth.invalid_api_key`.
pub(crate) fn tenant_of(token: &str) -> Result<Option<TenantId>, Error> {
    if let Some(rest) = token.strip_prefix(API_KEY_PREFIX) {
        // Độ dài cố định: 32 chữ hex, `_`, rồi phần ngẫu nhiên (không rỗng).
        let hex = rest.get(..32).ok_or_else(invalid_api_key)?;
        let random = rest.get(32..).and_then(|rest| rest.strip_prefix('_'));
        if random.is_none_or(str::is_empty)
            || !hex.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
        {
            return Err(invalid_api_key());
        }
        let id = Uuid::try_parse(hex).map_err(|_| invalid_api_key())?;
        return Ok(Some(TenantId::from_uuid(id)));
    }
    Ok(token.starts_with(LEGACY_API_KEY_PREFIX).then_some(DEFAULT_TENANT))
}

pub(crate) fn invalid_api_key() -> Error {
    Error::unauthenticated(
        "auth.invalid_api_key",
        "The API key is unknown or was revoked. Check that the whole key was sent, or create \
         a new one.",
    )
}

fn now() -> Timestamp {
    Timestamp::now()
}

/// Xoá dòng key `id` (permission của nó đi theo nhờ foreign key `ON DELETE CASCADE` của migration).
async fn delete_key(transaction: &TenantTx, tenant: &TenantContext, id: Uuid) -> Result<(), Error> {
    transaction.delete::<KeyRow>().filter(KeyRow::ID.eq(id)).exec().await?;
    // Bản ghi của key đi cùng key.
    let key = autoxide_kernel::unstable::access::ShareSubject::ApiKey(id);
    autoxide_kernel::unstable::access::Shares::forget_subject(transaction, tenant, key).await?;
    Ok(())
}

/// Thu hồi mọi API key của người dùng `user_id` trong `transaction` (của bên gọi, vd đặt lại mật khẩu). Mỗi key một
/// event. Trả số key đã thu hồi.
pub(crate) async fn revoke_all_in(
    transaction: &TenantTx,
    tenant: &TenantContext,
    outbox: &Outbox,
    actor: Actor,
    user_id: Uuid,
) -> Result<u64, Error> {
    let rows = transaction.find::<KeyRow>().filter(KeyRow::USER_ID.eq(user_id)).all().await?;
    for row in &rows {
        delete_key(transaction, tenant, row.id).await?;
        let before = events::ApiKeySnapshot {
            user_id,
            org_id: row.org_id,
            name: row.name.clone(),
            prefix: row.prefix.clone(),
        };
        let event = events::ApiKeyRevoked(Change::deleted(before));
        outbox.record(transaction, tenant, actor, key_subject(row.id), &event).await?;
    }
    Ok(rows.len() as u64)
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

#[cfg(test)]
#[path = "service_tests.rs"]
mod tests;

/// Thử phá cách đọc khách từ API key: chuỗi do bất kỳ ai gửi tới.
#[cfg(test)]
mod properties {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #[test]
        fn key_dung_dang_doc_lai_dung_khach(id in any::<u128>(), random in "[A-Za-z0-9_-]{1,60}") {
            let tenant = TenantId::from_uuid(Uuid::from_u128(id));
            let key = format!("{API_KEY_PREFIX}{}_{random}", tenant_hex(tenant));
            prop_assert_eq!(tenant_of(&key).unwrap(), Some(tenant));
        }

        #[test]
        fn chuoi_bat_ky_khong_panic_va_sai_dang_bi_tu_choi(raw in "\\PC{0,100}", rest in "\\PC{0,60}") {
            let _ = tenant_of(&raw);
            let key = format!("{API_KEY_PREFIX}{rest}");
            if let Ok(found) = tenant_of(&key) {
                // Nhận thì phải đúng dạng: 32 chữ hex thường, `_`, phần ngẫu nhiên không rỗng.
                let tenant = found.unwrap();
                let expected = format!("{}_", tenant_hex(tenant));
                prop_assert!(rest.starts_with(&expected) && rest.len() > expected.len());
            }
        }
    }
}
