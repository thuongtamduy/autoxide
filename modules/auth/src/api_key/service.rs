//! Service của API key: tạo, thu hồi (xác thực request mang key: `authenticate.rs`).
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
use uuid::fmt::Simple;

/// Mọi API key bắt đầu bằng chuỗi này: nhìn là biết đây là API key (không phải access
/// token), và công cụ quét secret nhận ra được khi key lỡ bị commit.
///
/// Dạng key: `axk1_<ID khách: 32 chữ hex thường>_<phần ngẫu nhiên>` — khách đọc
/// được theo độ dài cố định để chọn database TRƯỚC khi tra bản băm (phần ngẫu nhiên là base64url,
/// có thể chứa `_`, nên không tách theo `_`).
pub(crate) const API_KEY_PREFIX: &str = "axk1_";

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
        let read = tenant.db().read_latest();
        let row = read.find::<KeyRow>().filter(KeyRow::ID.eq(id)).one().await?;
        let owner = row.map(|row| row.user_id);
        // Key gắn đơn vị: `id` không có thật nhận cùng lời từ chối như key của người ngoài nhánh (`id` không phải tài khoản nào).
        self.roles.require_own_branch(tenant, caller, owner.unwrap_or(id)).await?;
        let owner = owner.ok_or_else(|| api_key_not_found(id))?;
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
    /// Đọc bản vừa commit, vì dẫn tới một lần ghi.
    async fn require_covers_owner(
        &self,
        tenant: &TenantContext,
        caller: &Principal,
        owner: Uuid,
    ) -> Result<(), Error> {
        use crate::user::entity::UserRow;
        let staff = tenant
            .db()
            .read_latest()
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
        // Khoá dòng chủ key trước dòng key (như tạo, xoay key, khoá / xoá tài khoản): thứ tự người dùng → key → khoá ghi
        // chia sẻ của khách ở mọi đường, không khoá chéo trên Postgres với lần xoá tài khoản thu hồi từng key.
        transaction
            .find::<crate::user::entity::UserRow>()
            .filter(crate::user::entity::UserRow::ID.eq(user_id))
            .for_update()
            .one()
            .await?;
        // Key của người khác: phạm vi của key người gọi xét lại dưới khoá (`owner`: chỉ key của chính mình, không xét).
        // Chính chủ trong phiên thì không so quyền với chính mình, như ở `revoke_any`.
        match owner {
            Some(_) => {}
            None if caller.is_session() && user_id == caller.user_id() => {
                self.roles.require_still_held(&transaction, tenant, caller).await?;
            }
            None => self.roles.by(caller).recheck(&transaction, tenant, user_id).await?,
        }
        // Lệnh khác vừa thu hồi key này trong lúc chờ khoá dòng chủ key: không ghi sự kiện lần hai.
        if !delete_key(&transaction, tenant, id).await? {
            return Err(api_key_not_found(id));
        }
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
            ActorKind::Human | ActorKind::System | ActorKind::Support | ActorKind::App => "human",
        }
    }
}

/// Chủ thể (subject) của event về API key `id`.
fn key_subject(id: Uuid) -> Option<String> {
    Some(format!("auth.api_key:{id}"))
}

/// ID khách dạng 32 chữ hex thường, như trong key.
pub(super) fn tenant_hex(tenant: TenantId) -> Simple {
    tenant.as_uuid().simple()
}

/// Xoá dòng key `id` (permission của nó đi theo nhờ foreign key `ON DELETE CASCADE` của migration). `false`: key đã không còn.
async fn delete_key(
    transaction: &TenantTx,
    tenant: &TenantContext,
    id: Uuid,
) -> Result<bool, Error> {
    let deleted = transaction.delete::<KeyRow>().filter(KeyRow::ID.eq(id)).exec().await?;
    // Bản ghi của key đi cùng key.
    let key = autoxide_kernel::unstable::access::ShareSubject::ApiKey(id);
    autoxide_kernel::unstable::access::Shares::forget_subject(transaction, tenant, key).await?;
    Ok(deleted == 1)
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

mod create;
pub(crate) use create::KeyOwner;

#[cfg(test)]
#[path = "service_tests.rs"]
mod tests;
