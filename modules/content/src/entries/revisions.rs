//! Revision: ảnh chụp đầy đủ các trường sửa được của một mục. Tạo ở service, nên
//! REST và MCP như nhau. Cây trang (cha), term và tác giả không nằm trong revision — chúng
//! có hiệu lực ngay, không qua nháp.

use autoxide_kernel::error::Error;
use autoxide_kernel::time::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::entity::published::PublishedRow;
use crate::entity::revision::RevisionRow;
use crate::entity::schedule::ScheduleRow;
use crate::entity::translation_request::TranslationRequestRow;

/// Vì sao có revision.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Reason {
    Initial,
    ExplicitSave,
    BackgroundSave,
    Published,
    Unpublished,
    Restored,
    Scheduled,
}

impl Reason {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Reason::Initial => "initial",
            Reason::ExplicitSave => "explicit_save",
            Reason::BackgroundSave => "background_save",
            Reason::Published => "published",
            Reason::Unpublished => "unpublished",
            Reason::Restored => "restored",
            Reason::Scheduled => "scheduled",
        }
    }
}

/// Các trường sửa được của một mục, như lưu trong `content_revisions.snapshot`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Snapshot {
    pub title: String,
    pub slug: String,
    pub excerpt: String,
    pub body: Value,
    pub featured_media_id: Option<Uuid>,
    pub featured_media_alt: String,
    pub meta_title: String,
    pub meta_description: String,
    pub og_media_id: Option<Uuid>,
    pub canonical_url: String,
    pub noindex: bool,
    /// Revision cũ không có trường này: coi là `false`.
    #[serde(default)]
    pub ai_generated: bool,
    /// Revision cũ không có trường này: coi là `false`.
    #[serde(default)]
    pub ai_assisted: bool,
}

impl Snapshot {
    pub(crate) fn of(entry: &Entry) -> Self {
        Snapshot {
            title: entry.title.clone(),
            slug: entry.slug.clone(),
            excerpt: entry.excerpt.clone(),
            body: serde_json::from_str(&entry.body)
                .unwrap_or_else(|_| crate::entries::body::empty()),
            featured_media_id: entry.featured_media_id,
            featured_media_alt: entry.featured_media_alt.clone(),
            meta_title: entry.meta_title.clone(),
            meta_description: entry.meta_description.clone(),
            og_media_id: entry.og_media_id,
            canonical_url: entry.canonical_url.clone(),
            noindex: entry.noindex,
            ai_generated: entry.ai_generated,
            ai_assisted: entry.ai_assisted,
        }
    }
}

/// Ghi một revision của `entry` (trạng thái hiện tại của nó), trong `transaction`.
pub(crate) async fn record(
    transaction: &TenantTx,
    tenant: &TenantContext,
    entry: &Entry,
    reason: Reason,
    by: Option<Uuid>,
    at: Timestamp,
) -> Result<Revision, Error> {
    let snapshot = serde_json::to_string(&Snapshot::of(entry)).map_err(Error::internal)?;
    let row = RevisionRow {
        id: Uuid::now_v7(),
        tenant_id: tenant.id().into(),
        entry_id: entry.id,
        snapshot,
        reason: reason.as_str().to_owned(),
        created_by: by,
        created_at: at,
    };
    transaction.insert(row.clone()).exec().await?;
    Ok(row)
}

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{AllTenants, Handle, InTenant, Queries as _, TenantKey, TenantTx, count};
use autoxide_kernel::job::{JobContext, JobHandler};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::{TenantContext, TenantId};

use crate::entries::{Entry, EntryFields};
use crate::permissions::{self, CONTENT_READ};
use crate::service::ContentService;

/// Một revision.
pub(crate) type Revision = RevisionRow;

pub(crate) const PRUNE: &str = "content.prune_revisions";

impl ContentService {
    /// Revision của mục `entry_id`, mới trước (mặc định). Cần `content.read`.
    pub(crate) async fn list_revisions(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        entry_id: Uuid,
        page: &PageRequest,
    ) -> Result<Page<Revision>, Error> {
        self.get(tenant, principal, entry_id).await?;
        tenant
            .db()
            .read()
            .find::<Revision>()
            .filter(Revision::ENTRY_ID.eq(entry_id))
            .page(Revision::ID, page)
            .await
    }

    /// Revision `id` của mục `entry_id`. Cần `content.read`.
    pub(crate) async fn get_revision(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        entry_id: Uuid,
        id: Uuid,
    ) -> Result<Revision, Error> {
        principal.require(&CONTENT_READ)?;
        // Mục ngoài phạm vi theo nút: như không có (bước 34).
        self.get(tenant, principal, entry_id).await.map_err(|error| {
            if error.code() == "content.not_found" { revision_not_found(id) } else { error }
        })?;
        revision_entity(&tenant.db().read(), id)
            .await?
            .filter(|row| row.entry_id == entry_id)
            .ok_or_else(|| revision_not_found(id))
    }

    /// Chép revision `id` vào bản nháp của mục `entry_id` (sinh revision `restored`); không tự
    /// đăng. Cần `content.write`.
    pub(crate) async fn restore(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        entry_id: Uuid,
        id: Uuid,
        expected: Option<Timestamp>,
    ) -> Result<Entry, Error> {
        permissions::require_create(principal)?;
        // Không cần `content.read`: khôi phục là sửa mục, quyền sửa (kể cả `content.write_own`
        // trên mục của mình) kiểm ở `update_inner`; ở đây chỉ kiểm revision thuộc mục.
        let revision = revision_entity(&tenant.db().read(), id)
            .await?
            .filter(|row| row.entry_id == entry_id)
            .ok_or_else(|| revision_not_found(id))?;
        // Quyền sửa mục (kể cả `content.write_own` trên mục của mình) kiểm ở `update_inner`.
        let snapshot: Snapshot =
            serde_json::from_str(&revision.snapshot).map_err(Error::internal)?;
        self.update_inner(
            tenant,
            principal,
            entry_id,
            fields_of(snapshot),
            crate::entries::Revise { forced: Some(Reason::Restored), restored_from: Some(id) },
            expected,
        )
        .await
    }

    /// Bớt revision của mỗi mục trên database của `sweep` xuống `AUTOXIDE_CONTENT_MAX_REVISIONS`, cũ đi
    /// trước — trừ revision bản công khai hay một lịch đang chờ còn trỏ tới. Job theo lịch chạy
    /// một lần mỗi database (bước 33): tìm (khách, mục) có quá nhiều revision trên cả database,
    /// rồi xoá theo từng khách. Trả số revision đã xoá.
    pub(crate) async fn prune_revisions(&self, sweep: &AllTenants<'_>) -> Result<u64, Error> {
        let keep = u64::from(self.config.max_revisions);
        // Handle mọi khách: quét cả database qua index `(tenant_id, entry_id, …)` để biết (khách, mục) nào quá
        // nhiều revision; xoá sau đó trên handle của chính khách đó.
        let crowded: Vec<(TenantKey, Uuid)> = sweep
            .read()
            .find::<Revision>()
            .select((Revision::TENANT_ID, Revision::ENTRY_ID))
            .group_by(Revision::TENANT_ID)
            .group_by(Revision::ENTRY_ID)
            .having(count::<Revision>().gt(i64::try_from(keep).unwrap_or(i64::MAX)))
            .all()
            .await?;
        let mut by_tenant: std::collections::BTreeMap<Uuid, Vec<Uuid>> = Default::default();
        for (tenant, entry) in crowded {
            by_tenant.entry(tenant.as_uuid()).or_default().push(entry);
        }
        let mut removed = 0;
        for (id, entries) in by_tenant {
            match self.databases.tenant(TenantId::from_uuid(id)).await {
                Ok(tenant) => removed += self.prune_tenant(&tenant, keep, entries).await?,
                // Khách đã bị xoá khỏi sổ: dữ liệu còn lại do việc xoá khách lo, không đoán ở đây.
                Err(error) => {
                    tracing::warn!(tenant_id = %id, error = %error, "content revision pruning skipped a tenant");
                }
            }
        }
        if removed > 0 {
            tracing::info!(revisions = removed, "old content revisions removed");
        }
        Ok(removed)
    }

    /// Phần của khách `tenant` trong [`prune_revisions`](Self::prune_revisions): các mục `crowded`.
    async fn prune_tenant(
        &self,
        tenant: &TenantContext,
        keep: u64,
        crowded: Vec<Uuid>,
    ) -> Result<u64, Error> {
        let mut removed = 0;
        let db = tenant.db();
        for entry_id in crowded {
            let read = db.read();
            let ids: Vec<Uuid> = read
                .find::<Revision>()
                .filter(Revision::ENTRY_ID.eq(entry_id))
                .order_desc(Revision::CREATED_AT)
                .order_desc(Revision::ID)
                .select((Revision::ID,))
                .all()
                .await?
                .into_iter()
                .map(|(id,)| id)
                .skip(usize::try_from(keep).unwrap_or(usize::MAX))
                .collect();
            let mut protected: Vec<Uuid> = read
                .find::<PublishedRow>()
                .filter(PublishedRow::ENTRY_ID.eq(entry_id))
                .select((PublishedRow::REVISION_ID,))
                .all()
                .await?
                .into_iter()
                .map(|(id,)| id)
                .collect();
            protected.extend(
                read.find::<ScheduleRow>()
                    .filter(ScheduleRow::ENTRY_ID.eq(entry_id))
                    .filter(ScheduleRow::STATUS.eq("scheduled".to_owned()))
                    .select((ScheduleRow::REVISION_ID,))
                    .all()
                    .await?
                    .into_iter()
                    .filter_map(|(id,)| id),
            );
            let doomed: Vec<Uuid> = ids.into_iter().filter(|id| !protected.contains(id)).collect();
            if doomed.is_empty() {
                continue;
            }
            let transaction = db.begin_write().await?;
            // Lịch có thể vừa ghim một revision trong lúc này: đọc lại trong transaction ghi, không xoá revision
            // đang được trỏ tới (cột `revision_id` của lịch có thể `NULL`, nên đọc ra thay vì subquery).
            let pinned: Vec<Uuid> = transaction
                .find::<ScheduleRow>()
                .filter(ScheduleRow::ENTRY_ID.eq(entry_id))
                .filter(ScheduleRow::STATUS.eq("scheduled".to_owned()))
                .select((ScheduleRow::REVISION_ID,))
                .all()
                .await?
                .into_iter()
                .filter_map(|(id,)| id)
                .collect();
            let mut pinned = pinned;
            // Bản dịch nhớ revision gốc nó dịch từ (cờ `translation_outdated` so với nó), yêu cầu dịch
            // còn chờ hay đang chạy đọc lại revision gốc: không xoá các revision đó.
            // Bản dịch cùng nhóm bản dịch với mục (lọc theo nhóm: có index, không quét bảng).
            let group = transaction
                .find::<Entry>()
                .filter(Entry::ID.eq(entry_id))
                .select((Entry::TRANSLATION_GROUP_ID,))
                .all()
                .await?
                .into_iter()
                .next()
                .map(|(group,)| group);
            pinned.extend(
                transaction
                    .find::<Entry>()
                    // Mục vừa bị xoá: không nhóm nào (UUID rỗng không khớp dòng nào).
                    .filter(Entry::TRANSLATION_GROUP_ID.eq(group.unwrap_or_default()))
                    .filter(
                        Entry::TRANSLATED_FROM_REVISION_ID.is_in(doomed.iter().copied().map(Some)),
                    )
                    .select((Entry::TRANSLATED_FROM_REVISION_ID,))
                    .all()
                    .await?
                    .into_iter()
                    .filter_map(|(id,)| id),
            );
            pinned.extend(
                transaction
                    .find::<TranslationRequestRow>()
                    .filter(TranslationRequestRow::SOURCE_ENTRY_ID.eq(entry_id))
                    .filter(TranslationRequestRow::STATUS.is_in([
                        crate::ai::translate::status::QUEUED.to_owned(),
                        crate::ai::translate::status::RUNNING.to_owned(),
                    ]))
                    .filter(TranslationRequestRow::SOURCE_REVISION_ID.is_in(doomed.iter().copied()))
                    .select((TranslationRequestRow::SOURCE_REVISION_ID,))
                    .all()
                    .await?
                    .into_iter()
                    .map(|(id,)| id),
            );
            let doomed: Vec<Uuid> = doomed.into_iter().filter(|id| !pinned.contains(id)).collect();
            let published = transaction.sub(PublishedRow::REVISION_ID);
            let deleted = transaction
                .delete::<Revision>()
                .filter(Revision::ID.is_in(doomed))
                // Một lịch có thể vừa chạy xong: revision nó ghim giờ là bản công khai.
                .filter(!Revision::ID.in_sub(published))
                .exec()
                .await?;
            transaction.commit().await?;
            removed += deleted;
        }
        Ok(removed)
    }

    /// Số revision của mục `entry_id` (cho test).
    #[cfg(test)]
    pub(crate) async fn revision_count(&self, tenant: &TenantContext, entry_id: Uuid) -> u64 {
        tenant
            .db()
            .read()
            .find::<Revision>()
            .filter(Revision::ENTRY_ID.eq(entry_id))
            .count()
            .await
            .map_or(0, |count| u64::try_from(count).unwrap_or(0))
    }
}

/// Job hằng ngày: dọn revision cũ.
pub(crate) struct Prune(pub std::sync::Arc<ContentService>);

#[autoxide_kernel::async_trait]
impl JobHandler for Prune {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let sweep = job.all_tenants(
            "content: entries with too many revisions, across every tenant on this database",
        );
        self.0.prune_revisions(&sweep).await.map(|_| ())
    }
}

/// Các trường của một ảnh chụp, dạng thay đổi cho bản nháp.
pub(crate) fn fields_of(snapshot: Snapshot) -> EntryFields {
    EntryFields {
        title: Some(snapshot.title),
        slug: Some(snapshot.slug),
        excerpt: Some(snapshot.excerpt),
        body: Some(snapshot.body),
        featured_media_id: Some(snapshot.featured_media_id),
        featured_media_alt: Some(snapshot.featured_media_alt),
        meta_title: Some(snapshot.meta_title),
        meta_description: Some(snapshot.meta_description),
        og_media_id: Some(snapshot.og_media_id),
        canonical_url: Some(snapshot.canonical_url),
        custom_fields: None,
        noindex: Some(snapshot.noindex),
        ai_generated: Some(snapshot.ai_generated),
        // Khôi phục bản cũ không bỏ nhãn AI: nội dung hiện tại có thể đã dùng gợi ý.
        ai_assisted: snapshot.ai_assisted.then_some(true),
        translated_from: None,
    }
}

/// Revision `id`, đọc thẳng (không kiểm quyền — cho job); `None`: không có.
pub(crate) async fn revision_entity(
    handle: &impl Handle<Access = InTenant>,
    id: Uuid,
) -> Result<Option<Revision>, Error> {
    handle.find::<Revision>().filter(Revision::ID.eq(id)).one().await
}

pub(crate) fn revision_not_found(id: Uuid) -> Error {
    Error::not_found("content.revision_not_found", "This entry has no revision `{id}`.")
        .with_param("id", id)
}
