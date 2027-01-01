//! File đang dùng ở đâu (`GET /api/v1/files/{id}/usages`): các bản ghi của module khác đang gắn file, theo sổ gắn file
//! (`attachments.rs`), để biết xoá hay thay ảnh thì đụng tới gì.
//!
//! - Người xem được file thì hỏi được. Xem được file KHÔNG có nghĩa là xem được bản ghi: một người có thể thấy ảnh của mình bị gắn
//!   vào hồ sơ khiếu nại. Bản ghi người gọi không xem được vẫn được tính (không thì họ tưởng file không ai dùng), nhưng chỉ còn là
//!   "một bản ghi bạn không xem được": không loại, không khoá, không tên.
//! - "Xem được bản ghi": như trang hoạt động của kernel (`GET /kernel/records/{kind}/{id}/activity`): có `<module>.read`
//!   trên cả khách, và sổ đối tượng (`resource_type` module chủ đăng ký) trả bản ghi đó cho đúng người gọi. Module không đăng ký
//!   loại bản ghi thì không ai xem được chi tiết ở đây: đóng khi không biết.
//!   Chặt hơn trang đó một chút: quyền chỉ giữ ở một nhánh và key chỉ vài bản ghi luôn không đủ.
//! - Cùng luật đó cho danh sách file lọc theo bản ghi (`GET /files?attached_to=…`, [`FileService::sees_record`]): người tải ảnh đoán đúng
//!   khoá thì không được biết bản ghi có dùng ảnh của mình.
//! - Thứ tự và con trỏ trang đi theo lúc gắn, không theo khoá bản ghi: con trỏ là chữ client giải mã được.

use std::collections::HashMap;

use autoxide_kernel::access::{Permission, Principal, Scope};
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::i18n::Language;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::resource::Resource;
use autoxide_kernel::tenancy::{TenantContext, root_of};
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

use crate::api::RecordKey;
use crate::entity::AttachmentRow;
use crate::service::FileService;

pub(crate) mod http;

/// Một bản ghi đang gắn file.
#[derive(Debug)]
pub(crate) struct Usage {
    pub attached_at: Timestamp,
    /// Bản ghi phải giữ file (`keep.rs`): chừng nào còn thì không ai xoá được file.
    pub must_keep: bool,
    /// `None`: người gọi không xem được bản ghi.
    pub record: Option<(RecordKey, Resource)>,
}

impl FileService {
    /// Một trang bản ghi đang gắn file `id`, mới gắn trước (mặc định). Tên bản ghi theo `language` khi module chủ có bản dịch.
    pub(crate) async fn usages(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        page: &PageRequest,
        language: Language,
    ) -> Result<Page<Usage>, Error> {
        self.get(tenant, principal, id).await?;
        let read = tenant.db().read();
        // Mọi dòng cùng một file nên cột phụ không phân định gì; giờ gắn của một file không trùng nhau (`attach_file`).
        let links = read.find::<AttachmentRow>().filter(AttachmentRow::FILE_ID.eq(id));
        let links = links
            .page_by_keyed(
                AttachmentRow::CREATED_AT,
                |link| link.created_at,
                AttachmentRow::FILE_ID,
                |link| link.file_id,
                page,
            )
            .await?;
        let keys = links.data.iter().map(|link| RecordKey::parse(&link.record));
        let keys = keys.collect::<Result<Vec<_>, _>>()?;
        let mut seen = self.seen_records(tenant, principal, keys, language).await?;
        Ok(links.map(|link| Usage {
            attached_at: link.created_at,
            must_keep: link.kept == Some(true),
            record: seen.remove(&link.record),
        }))
    }

    /// Người gọi xem được bản ghi `record` không. Hỏi trước khi trả lời điều gì về bản ghi mà họ nêu khoá.
    pub(crate) async fn sees_record(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        record: &RecordKey,
    ) -> Result<bool, Error> {
        // Chỉ hỏi có hay không: tên bản ghi bằng tiếng nào cũng được.
        let keys = vec![record.clone()];
        let seen = self.seen_records(tenant, principal, keys, Language::En).await?;
        Ok(seen.contains_key(record.as_str()))
    }

    /// Những bản ghi trong `keys` mà người gọi xem được, theo khoá bản ghi: mỗi loại hỏi module chủ một lần.
    async fn seen_records(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        keys: Vec<RecordKey>,
        language: Language,
    ) -> Result<HashMap<String, (RecordKey, Resource)>, Error> {
        let mut by_kind: HashMap<String, Vec<RecordKey>> = HashMap::new();
        for key in keys {
            by_kind.entry(key.kind().to_owned()).or_default().push(key);
        }
        let mut seen = HashMap::new();
        for (kind, keys) in by_kind {
            if !self.reads_kind(principal, &kind) {
                continue;
            }
            let ids: Vec<String> = keys.iter().map(|key| key.id().to_owned()).collect();
            let mut found =
                self.resources.resolve(tenant, &kind, principal, &ids, language).await?;
            seen.extend(keys.into_iter().filter_map(|key| {
                let resource = found.remove(key.id())?;
                Some((key.as_str().to_owned(), (key, resource)))
            }));
        }
        Ok(seen)
    }

    /// Người gọi đọc được bản ghi loại `kind` ở mọi đơn vị, và có ai trả lời về loại đó.
    fn reads_kind(&self, principal: &Principal, kind: &str) -> bool {
        let module = kind.split('.').next().unwrap_or_default();
        let reader = format!("{module}.read");
        self.resources.knows(kind)
            && self
                .permissions
                .iter()
                .find(|permission| permission.name() == reader)
                .is_some_and(|permission| reads_whole_tenant(principal, permission))
    }
}

/// `permission` có hiệu lực trên cả khách. Sổ đối tượng không nói bản ghi thuộc đơn vị nào, nên quyền chỉ ở một nhánh, hay của key
/// chỉ cho vài bản ghi, không đủ để nói "xem được".
fn reads_whole_tenant(principal: &Principal, permission: &Permission) -> bool {
    let root = root_of(principal.tenant_id());
    let everywhere = principal.grant_map().is_none_or(|grants| {
        grants.get(permission.name()).is_some_and(|grants| {
            grants.iter().any(|grant| {
                grant.scope == Scope::Tenant || (grant.scope == Scope::Subtree && grant.org == root)
            })
        })
    });
    everywhere
        && !principal.has_record_fence()
        && principal.fence().is_none()
        && principal.require_at_root(permission).is_ok()
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod filter_tests;
