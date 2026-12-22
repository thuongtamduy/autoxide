//! Xác thực request mang API key: đọc khách trong key, tra bản băm ở database của khách đó, dựng quyền của key.
//!
//! Quyền thật của một key = permission ghi trên key ∩ permission HIỆN TẠI của chủ
//! key. Chủ key mất một quyền (đổi role) thì key mất theo ngay; chủ key bị khoá thì
//! key không dùng được.

use autoxide_kernel::access::{ActorKind, Principal};
use autoxide_kernel::db::{Cond, Queries as _};
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::{OrgId, TenantContext, TenantId};
use autoxide_kernel::time::{Duration, Timestamp};
use uuid::Uuid;

use super::entity::{KeyPermissionRow, KeyRow};
use super::service::{API_KEY_PREFIX, ApiKeyService, KeyKind as _};
use crate::token;

/// Ghi `last_used_at` nhiều nhất một lần mỗi chừng này giây cho mỗi key: biết key còn
/// được dùng mà không biến mỗi request thành một lần ghi.
const LAST_USED_RESOLUTION_SECONDS: i64 = 60;

impl ApiKeyService {
    /// Bên gọi của một request mang API key `secret`, tra ở khách `tenant` — khách ghi trong key
    /// ([`tenant_of`]). Bản băm là của cả key, nên ghép ID khách khác vào phần ngẫu nhiên của key
    /// này thì không khớp dòng nào.
    pub(crate) async fn authenticate(
        &self,
        tenant: &TenantContext,
        secret: &str,
        facts: &crate::role::conditions::RequestFacts,
    ) -> Result<Principal, Error> {
        let now = Timestamp::now();
        // Bản vừa commit, không bản sao có thể trễ: key vừa thu hồi (xoá dòng) bị từ chối ngay ở request kế tiếp.
        let read = tenant.db().read_latest();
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
        // Tính năng theo gói ở mỗi lần dùng, như lúc tạo và lúc duyệt: gói bỏ `auth.api_keys` thì key đang chạy cũng
        // ngừng (như token SCIM). Kiểm sau khi tìm thấy key: key sai không tốn lần đọc gói.
        self.roles.entitlements().require_feature(tenant.id(), &super::API_KEYS_FEATURE).await?;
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
        // Loại bên gọi theo CHỦ key trước: key của tài khoản dịch vụ luôn là `Service`, và chỉ nó — key loại `service` của
        // người thật (không tạo được từ nay; dữ liệu cũ đã đổi sang `human` ở migration) vẫn tính là người. Nhờ vậy
        // `actor_kind() == Service` ⇔ tài khoản dịch vụ: audit, `privacy` dựa vào đó.
        let kind = match (user.service_account, ActorKind::of_key(&row.kind)) {
            (true, _) => ActorKind::Service,
            (false, ActorKind::Service) => ActorKind::Human,
            (false, kind) => kind,
        };
        let mut principal = owner
            .only(granted.iter().map(String::as_str))
            .via_api_key(row.id)
            .with_actor_kind(kind);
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
}

/// Khách ghi trong chuỗi `token` nếu nó là API key: `Ok(None)` khi không phải API key (vd access
/// token); key `axk1_…` sai dạng → `auth.invalid_api_key`.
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
    Ok(None)
}

pub(crate) fn invalid_api_key() -> Error {
    Error::unauthenticated(
        "auth.invalid_api_key",
        "The API key is unknown or was revoked. Check that the whole key was sent, or create \
         a new one.",
    )
}

/// Thử phá cách đọc khách từ API key: chuỗi do bất kỳ ai gửi tới.
#[cfg(test)]
mod properties {
    use super::*;
    use crate::api_key::service::tenant_hex;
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
