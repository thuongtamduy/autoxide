//! Số liệu gộp của thư viện cho trang quản trị (đề bài giao diện B5): tóm tắt cả thư viện,
//! số item trong từng thư mục, tên người tải lên. Mỗi thứ là một câu truy vấn cho cả trang —
//! không gọi lặp theo từng dòng.

use std::collections::HashMap;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Queries as _, count, sum};
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use uuid::Uuid;

use crate::entity::item::Model as Item;
use crate::permissions::MEDIA_READ;
use crate::service::MediaService;

/// Loại đối tượng "tài khoản người dùng" trong sổ đối tượng của kernel (module `auth` đăng ký;
/// chương trình không có `auth` thì không có tên). `media` không phụ thuộc `auth`.
const USER_KIND: &str = "auth.user";

/// Tóm tắt thư viện (item ngoài thùng rác).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LibrarySummary {
    pub items: i64,
    pub bytes: i64,
    pub images_missing_alt: i64,
    pub trashed_items: i64,
}

impl MediaService {
    /// Tổng số item, tổng dung lượng, số ảnh thiếu `alt` (ngoài thùng rác) và số item trong thùng
    /// rác. Cần `media.read`.
    pub(crate) async fn summary(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
    ) -> Result<LibrarySummary, Error> {
        principal.may_attempt(&MEDIA_READ)?;
        // Chỉ item người gọi được thấy (nút, hay chỉ item của mình): số gộp không lộ thư viện của
        // đơn vị khác.
        let scope = principal.scope(&MEDIA_READ, Item::ORG_ID, Some(Item::UPLOADED_BY))?;
        let read = tenant.db().read();
        // `sum` của kernel ép về BIGINT và trả 0 khi không có dòng, như hai database đọc giống nhau.
        let totals: Vec<(i64, i64)> = read
            .find::<Item>()
            .filter(scope.clone())
            .filter(Item::TRASHED_AT.is_null())
            .select((count(), sum(Item::SIZE)))
            .all()
            .await?;
        let (items, bytes) = totals.into_iter().next().unwrap_or_default();
        let images_missing_alt = read
            .find::<Item>()
            .filter(scope.clone())
            .filter(Item::TRASHED_AT.is_null())
            .filter(crate::service::alt_missing())
            .count()
            .await?;
        let trashed_items = read
            .find::<Item>()
            .filter(scope)
            .filter(Item::TRASHED_AT.is_not_null())
            .count()
            .await?;
        Ok(LibrarySummary { items, bytes, images_missing_alt, trashed_items })
    }

    /// Số item (ngoài thùng rác) nằm thẳng trong từng thư mục `folders` (không tính thư mục con);
    /// thư mục không có item thì vắng trong kết quả. Chỉ đếm item `principal` được thấy.
    pub(crate) async fn folder_item_counts(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        folders: &[Uuid],
    ) -> Result<HashMap<Uuid, i64>, Error> {
        let Ok(scope) = principal.scope(&MEDIA_READ, Item::ORG_ID, Some(Item::UPLOADED_BY)) else {
            return Ok(HashMap::new());
        };
        if folders.is_empty() {
            return Ok(HashMap::new());
        }
        let rows: Vec<(Uuid, i64)> = tenant
            .db()
            .read()
            .find::<Item>()
            .filter(scope)
            .filter(Item::TRASHED_AT.is_null())
            .filter(Item::FOLDER_ID.is_in(folders.iter().copied()))
            .select((Item::FOLDER_ID, count()))
            .group_by(Item::FOLDER_ID)
            .all()
            .await?;
        Ok(rows.into_iter().collect())
    }

    /// Tên hiển thị của người tải lên `ids`, tra theo lô qua sổ đối tượng. Người đã bị xoá, hay
    /// chương trình không có module tài khoản: vắng trong kết quả.
    pub(crate) async fn uploader_names(
        &self,
        tenant: &TenantContext,
        ids: &[Uuid],
    ) -> Result<HashMap<Uuid, String>, Error> {
        if ids.is_empty() || !self.resources.knows(USER_KIND) {
            return Ok(HashMap::new());
        }
        let keys: Vec<String> = ids.iter().map(ToString::to_string).collect();
        let found = self.resources.resolve_many(tenant, USER_KIND, &keys, None).await?;
        Ok(found
            .into_iter()
            .filter_map(|(id, resource)| Some((id.parse().ok()?, resource.title)))
            .collect())
    }
}
