//! Khu dùng chung nhiều trang (bước 67): một bố cục khối (vd dải
//! khuyến mại cuối trang) đặt vào nhiều trang bằng khối `content.shared_section {id}`. Lúc đọc công
//! khai, khối được thay bằng nội dung hiện tại của khu (một câu truy vấn cho mọi khu của trang) — sửa
//! khu là mọi trang đổi theo, không phải đăng lại trang. Khu không chứa khu khác (không lồng, không
//! vòng). Xoá khu còn trang dùng → 409 kèm số trang.

pub(crate) mod public;

use autoxide_kernel::access::{OrgTarget, Principal};
use autoxide_kernel::db::{Handle, InTenant, Queries as _, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Actor, Change};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::{OrgId, TenantContext, root_of};
use autoxide_kernel::time::Timestamp;
use serde_json::Value;
use uuid::Uuid;

use crate::entity::shared_section::SharedSectionRow;
use crate::entries::Entry;
use crate::entries::layout;
use crate::events::{self, SharedSectionSnapshot};
use crate::permissions::{CONTENT_READ, CONTENT_WRITE};
use crate::publishing::Published;
use crate::service::{ContentService, now};

/// Loại của khu trong tập bản ghi trích từ bố cục (kiểm cùng chỗ với bản ghi nhúng).
pub(crate) const KIND: &str = "content.shared_section";
const NAME_MAX: usize = 120;

pub(crate) type SharedSection = SharedSectionRow;

/// Dữ liệu tạo / thay một khu.
pub(crate) struct SectionInput {
    pub name: String,
    pub layout: Value,
    pub org_id: Option<Uuid>,
}

pub(crate) fn shared_section_not_found(id: Uuid) -> Error {
    Error::not_found("content.shared_section_not_found", "There is no shared section {id}.")
        .with_param("id", id)
}

// Loại có chủ (`created_by`): độ sâu `own` chỉ với tới dòng của chính người gọi, dòng mất người tạo là của không ai —
// khớp điều kiện danh sách (lọc theo cột chủ).
fn target(row: &SharedSection) -> OrgTarget {
    OrgTarget::owned(OrgId::from_uuid(row.org_id), row.created_by)
}

impl ContentService {
    /// Một trang khu dùng chung trong phạm vi `content.read` của người gọi.
    pub(crate) async fn list_shared_sections(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        page: &PageRequest,
    ) -> Result<Page<SharedSection>, Error> {
        principal.may_attempt(&CONTENT_READ)?;
        let scope = principal.scope(
            &CONTENT_READ,
            SharedSection::ORG_ID,
            Some(SharedSection::CREATED_BY),
        )?;
        tenant.db().read().find::<SharedSection>().filter(scope).page(SharedSection::ID, page).await
    }

    /// Khu `id`. Cần `content.read` ở nút của khu.
    pub(crate) async fn shared_section(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<SharedSection, Error> {
        principal.may_attempt(&CONTENT_READ)?;
        let read = tenant.db().read();
        let row = find(&read, id).await?;
        hidden(principal.require_at(&read, &CONTENT_READ, target(&row)).await, id)?;
        Ok(row)
    }

    /// Tạo khu. Cần `content.write` ở nút của khu (mặc định: gốc).
    pub(crate) async fn create_shared_section(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        input: SectionInput,
    ) -> Result<SharedSection, Error> {
        principal.may_attempt(&CONTENT_WRITE)?;
        let org = input.org_id.map_or(root_of(tenant.id()), OrgId::from_uuid);
        let (name, text) = self.check_section(tenant, &input).await?;
        let at = now();
        let transaction = tenant.db().begin_write().await?;
        // Khu mới là của người tạo: luật ghi như sửa / xoá nó (`own` trong nhánh của grant).
        let mine = OrgTarget::owned(org, Some(principal.user_id()));
        principal.require_write_at(&transaction, &CONTENT_WRITE, mine).await?;
        let row = SharedSection {
            id: Uuid::now_v7(),
            tenant_id: tenant.id().into(),
            org_id: org.as_uuid(),
            name,
            layout: text,
            created_by: Some(principal.user_id()),
            created_at: at,
            updated_at: at,
        };
        transaction.insert(row.clone()).exec().await?;
        self.record_section(&transaction, tenant, principal, None, Some(&row), 0).await?;
        transaction.commit().await?;
        Ok(row)
    }

    /// Thay tên và bố cục của khu `id`. `expected`: phiên bản đã đọc. Mọi trang dùng khu đổi theo.
    pub(crate) async fn put_shared_section(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        input: SectionInput,
        expected: Option<Timestamp>,
    ) -> Result<SharedSection, Error> {
        principal.may_attempt(&CONTENT_WRITE)?;
        let (name, text) = self.check_section(tenant, &input).await?;
        let at = now();
        let transaction = tenant.db().begin_write().await?;
        let before = find(&transaction, id).await?;
        hidden(principal.require_at(&transaction, &CONTENT_READ, target(&before)).await, id)?;
        principal.require_write_at(&transaction, &CONTENT_WRITE, target(&before)).await?;
        if expected.is_some_and(|expected| expected != before.updated_at) {
            return Err(autoxide_kernel::version::changed());
        }
        let changed = transaction
            .update::<SharedSection>()
            .set(SharedSection::NAME, name.clone())
            .set(SharedSection::LAYOUT, text.clone())
            .set(SharedSection::UPDATED_AT, at)
            .filter(SharedSection::ID.eq(id))
            .exec()
            .await?;
        // Khu vừa bị xoá đồng thời: như mọi thay đổi đồng thời của bản đã đọc.
        if changed == 0 {
            return Err(autoxide_kernel::version::changed());
        }
        let after = SharedSection { name, layout: text, updated_at: at, ..before.clone() };
        let pages = self.pages_using(&transaction, id).await?;
        self.record_section(&transaction, tenant, principal, Some(&before), Some(&after), pages)
            .await?;
        transaction.commit().await?;
        Ok(after)
    }

    /// Xoá khu `id`; còn trang (bản nháp hay bản đăng) dùng → 409 `content.shared_section_in_use`.
    pub(crate) async fn delete_shared_section(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        expected: Option<Timestamp>,
    ) -> Result<(), Error> {
        principal.may_attempt(&CONTENT_WRITE)?;
        let transaction = tenant.db().begin_write().await?;
        let before = find(&transaction, id).await?;
        hidden(principal.require_at(&transaction, &CONTENT_READ, target(&before)).await, id)?;
        principal.require_write_at(&transaction, &CONTENT_WRITE, target(&before)).await?;
        if expected.is_some_and(|expected| expected != before.updated_at) {
            return Err(autoxide_kernel::version::changed());
        }
        let pages = self.pages_using(&transaction, id).await?;
        if pages > 0 {
            return Err(Error::conflict(
                "content.shared_section_in_use",
                "{count} pages use this shared section; remove it from them first.",
            )
            .with_param("count", pages));
        }
        transaction.delete::<SharedSection>().filter(SharedSection::ID.eq(id)).exec().await?;
        self.record_section(&transaction, tenant, principal, Some(&before), None, 0).await?;
        transaction.commit().await?;
        Ok(())
    }

    /// Kiểm tên và bố cục của khu (như thân `layout` của trang; khu không chứa khu). Mọi lỗi một
    /// lần. Trả tên đã cắt khoảng trắng và bố cục dạng chữ.
    async fn check_section(
        &self,
        tenant: &TenantContext,
        input: &SectionInput,
    ) -> Result<(String, String), Error> {
        let mut problems = Vec::new();
        let name = input.name.trim().to_owned();
        if name.is_empty() || name.chars().count() > NAME_MAX {
            problems.push(
                FieldError::new("name", "length", "must be 1 to {max} characters")
                    .with_param("max", NAME_MAX),
            );
        }
        if !layout::is_layout(&input.layout) {
            problems.push(FieldError::new("layout.type", "invalid", "must be `layout`"));
            return Err(Error::validation(problems));
        }
        let info = self.check_body(tenant, "page", &input.layout, &mut problems).await?;
        // Quét thẳng bố cục: báo cả khi bố cục còn lỗi khác (mọi lỗi một lần).
        if layout::blocks_of(&input.layout).iter().any(|(block, _, _)| *block == KIND) {
            problems.push(FieldError::new(
                "layout",
                "nested",
                "a shared section cannot hold another shared section",
            ));
        }
        let media = info.media_ids.iter().map(|id| ("layout".to_owned(), *id)).collect();
        self.check_media_ids(tenant, media, false, &mut problems).await?;
        let org = input.org_id.map_or(root_of(tenant.id()), OrgId::from_uuid);
        self.check_records(tenant, org, &info.records, &mut problems).await?;
        // Lỗi của bộ kiểm bố cục mang tiền tố `body`: khu gọi trường là `layout`.
        for problem in &mut problems {
            if let Some(rest) = problem.field.strip_prefix("body") {
                problem.field = format!("layout{rest}");
            }
        }
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        let text = serde_json::to_string(&input.layout).map_err(Error::internal)?;
        Ok((name, text))
    }

    /// Khu `ids` (chuỗi) có thật và thuộc website của nút `org` (nút đó hay nút cấp trên) không; khu
    /// thiếu vào `problems`. Khu của cửa hàng khác như không có: không đem bố cục của nút này lên
    /// website của nút kia.
    pub(crate) async fn check_shared_ids(
        &self,
        tenant: &TenantContext,
        org: OrgId,
        ids: &[String],
        problems: &mut Vec<FieldError>,
    ) -> Result<(), Error> {
        let parsed: Vec<Uuid> = ids.iter().filter_map(|id| Uuid::parse_str(id).ok()).collect();
        let found: Vec<Uuid> = if parsed.is_empty() {
            Vec::new()
        } else {
            tenant
                .db()
                .read()
                .find::<SharedSection>()
                .filter(SharedSection::ID.is_in(parsed))
                .filter(
                    SharedSection::ORG_ID
                        .is_in(crate::permissions::website_lineage(tenant, org).await?),
                )
                .select((SharedSection::ID,))
                .all()
                .await?
                .into_iter()
                .map(|(id,)| id)
                .collect()
        };
        for id in ids {
            if !Uuid::parse_str(id).is_ok_and(|id| found.contains(&id)) {
                problems.push(
                    FieldError::new(
                        "body",
                        "shared_section_not_found",
                        "there is no shared section {id}",
                    )
                    .with_param("id", id),
                );
            }
        }
        Ok(())
    }

    /// Số trang (bản nháp hay bản đăng) có khối dùng khu `id`. Quét chữ trong thân trang của khách:
    /// chỉ chạy khi sửa hay xoá khu (hiếm), không ở đường đọc công khai.
    async fn pages_using(&self, transaction: &TenantTx, id: Uuid) -> Result<u64, Error> {
        // ID ở dạng chữ thường (`Uuid::to_string`); kernel so không phân biệt hoa thường.
        let needle = id.to_string();
        let drafts = transaction
            .find::<Entry>()
            .filter(Entry::KIND.eq("page".to_owned()))
            .filter(Entry::BODY.contains(&needle))
            .count()
            .await?;
        // Trang đã đăng mà bản nháp đã bỏ khu vẫn đang hiện khu: đếm cả bản đăng, không đếm trùng.
        let in_drafts = transaction
            .sub(Entry::ID)
            .filter(Entry::KIND.eq("page".to_owned()))
            .filter(Entry::BODY.contains(&needle));
        let published = transaction
            .find::<Published>()
            .filter(Published::KIND.eq("page".to_owned()))
            .filter(Published::BODY.contains(&needle))
            .filter(!Published::ENTRY_ID.in_sub(in_drafts))
            .count()
            .await?;
        Ok(u64::try_from(drafts + published).unwrap_or(0))
    }

    async fn record_section(
        &self,
        connection: &TenantTx,
        tenant: &TenantContext,
        principal: &Principal,
        before: Option<&SharedSection>,
        after: Option<&SharedSection>,
        pages: u64,
    ) -> Result<(), Error> {
        let view = |row: &SharedSection| SharedSectionSnapshot {
            id: row.id,
            name: row.name.clone(),
            org_id: row.org_id,
            pages: None,
        };
        let id = after.or(before).map_or(Uuid::nil(), |row| row.id);
        let after_view = after.map(|row| SharedSectionSnapshot { pages: Some(pages), ..view(row) });
        let event = events::SharedSectionChanged(Change::new(before.map(view), after_view));
        self.outbox
            .record(
                connection,
                tenant,
                Actor::from(principal),
                events::subject("shared_section", id),
                &event,
            )
            .await?;
        Ok(())
    }
}

async fn find(
    connection: &impl Handle<Access = InTenant>,
    id: Uuid,
) -> Result<SharedSection, Error> {
    connection
        .find::<SharedSection>()
        .filter(SharedSection::ID.eq(id))
        .one()
        .await?
        .ok_or_else(|| shared_section_not_found(id))
}

/// Ngoài phạm vi đọc: như không có (không lộ khu tồn tại).
fn hidden(result: Result<(), Error>, id: Uuid) -> Result<(), Error> {
    result.map_err(|error| {
        if error.code() == "org_out_of_scope" { shared_section_not_found(id) } else { error }
    })
}
