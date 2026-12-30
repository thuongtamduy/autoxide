//! Danh sách API key (tách khỏi `service.rs` theo trách nhiệm): key của bên gọi và key của mọi
//! người cho người quản lý. Đọc qua lớp `db` của kernel: handle `tenant.db()` tự lọc theo
//! khách.

use std::collections::HashMap;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Queries, TenantRead};
use autoxide_kernel::error::Error;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::access::Credential;
use uuid::Uuid;

use super::entity::{KeyPermissionRow, KeyRow};
use super::service::{ApiKey, ApiKeyService, to_api_key};

impl ApiKeyService {
    /// Một trang key của người dùng `user_id`, mới tạo trước (mặc định).
    pub(crate) async fn list(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
        page: &PageRequest,
    ) -> Result<Page<ApiKey>, Error> {
        self.list_where(tenant, user_id, None, page).await
    }

    /// Key của bên gọi (`GET /api-keys`, tool `list_api_keys`), theo loại credential (UT-2): phiên đăng nhập thấy mọi key
    /// của mình; API key chỉ thấy chính nó (key quyền thấp không dò được các key khác của cùng chủ); token OAuth hay
    /// loại credential khác: danh sách rỗng — client làm thay người dùng không quản lý credential của họ.
    pub(crate) async fn list_own(
        &self,
        tenant: &TenantContext,
        caller: &Principal,
        page: &PageRequest,
    ) -> Result<Page<ApiKey>, Error> {
        let only = match caller.credential() {
            Credential::Session => None,
            Credential::ApiKey(own) => Some(own),
            // UUID rỗng không phải ID của key nào: trang rỗng.
            _ => Some(Uuid::nil()),
        };
        self.list_where(tenant, caller.user_id(), only, page).await
    }

    async fn list_where(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
        only: Option<Uuid>,
        page: &PageRequest,
    ) -> Result<Page<ApiKey>, Error> {
        let read = tenant.db().read();
        let mut find = read.find::<KeyRow>().filter(KeyRow::USER_ID.eq(user_id));
        if let Some(only) = only {
            find = find.filter(KeyRow::ID.eq(only));
        }
        let page = find.page(KeyRow::ID, page).await?;
        with_permissions(&read, page).await
    }

    /// Một trang key của mọi người dùng (chỉ của `owner` khi có), mới tạo trước (mặc định). Cần
    /// `auth.api_keys.manage`. Chỉ key của tài khoản `caller` thấy được (`role::visible_accounts`).
    pub(crate) async fn list_all(
        &self,
        tenant: &TenantContext,
        caller: &Principal,
        owner: Option<Uuid>,
        status: Option<&str>,
        page: &PageRequest,
    ) -> Result<Page<ApiKey>, Error> {
        // Người duyệt (không quản lý key) chỉ thấy key đang chờ duyệt.
        let status = if caller.has(&crate::permissions::API_KEYS_MANAGE) {
            status
        } else if caller.has(&crate::permissions::API_KEYS_APPROVE) {
            Some(super::approval::PENDING)
        } else {
            // Không có quyền nào: lỗi `permission_denied` nêu quyền quản lý.
            caller.require(&crate::permissions::API_KEYS_MANAGE)?;
            status
        };
        let read = tenant.db().read();
        let mut find = read.find::<KeyRow>().filter(crate::role::visible_accounts(
            &read,
            tenant,
            caller,
            KeyRow::USER_ID,
        ));
        if let Some(owner) = owner {
            find = find.filter(KeyRow::USER_ID.eq(owner));
        }
        if let Some(status) = status {
            find = find.filter(KeyRow::STATUS.eq(status.to_owned()));
        }
        let page = find.page(KeyRow::ID, page).await?;
        with_permissions(&read, page).await
    }
}

/// Gắn permission đã trao vào từng key của trang (một truy vấn cho cả trang, sắp theo tên permission).
async fn with_permissions(
    read: &TenantRead<'_>,
    page: Page<KeyRow>,
) -> Result<Page<ApiKey>, Error> {
    let ids: Vec<Uuid> = page.data.iter().map(|row| row.id).collect();
    let rows = read
        .find::<KeyPermissionRow>()
        .filter(KeyPermissionRow::API_KEY_ID.is_in(ids))
        .order_asc(KeyPermissionRow::PERMISSION)
        .all()
        .await?;
    let mut granted: HashMap<Uuid, Vec<String>> = HashMap::new();
    for row in rows {
        granted.entry(row.api_key_id).or_default().push(row.permission);
    }
    Ok(page.map(|row| {
        let permissions = granted.remove(&row.id).unwrap_or_default();
        to_api_key(row, permissions)
    }))
}
