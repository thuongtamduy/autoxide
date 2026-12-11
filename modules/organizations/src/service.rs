//! Service của cây tổ chức: MỌI logic nằm ở đây; REST và MCP chỉ gọi vào.
//!
//! Cấu trúc cây (cha, độ sâu, bảng tổ tiên, cờ ghi được) do `OrgTree` của kernel giữ; bảng của
//! module giữ phần nghĩa (tên, loại, mã, trạng thái). Mỗi lệnh đổi cây làm cả hai trong CÙNG
//! transaction, cùng event của nó.
//!
//! Thứ tự khoá: lệnh đổi cây gọi `OrgTree::lock` (khoá dòng gốc của khách) TRƯỚC mọi kiểm tra khác
//! — kể cả `require_write_at` (khoá chia sẻ cùng dòng đó) — nên hai lệnh đổi cây cùng khách nối
//! đuôi nhau, không deadlock. Đã giữ khoá đó thì kiểm ghi bằng `require_write_at_unlocked`: mọi lệnh đổi cờ ghi
//! được (`OrgTree::set_writable`) hay đổi cây đều khoá dòng gốc trước, nên chúng chờ transaction này xong; câu đọc nhánh
//! chạy sau khi đã có khoá nên thấy bản mới nhất. Khoá chia sẻ lại dòng gốc và nhánh chỉ thêm câu SQL.
//!
//! Quyền theo độ sâu: danh sách lọc bằng `Principal::scope` trên cột `id` (nút là bản
//! ghi của chính nó); một nút ngoài phạm vi báo như không có (404, không lộ tồn tại); nút đích do
//! người gọi tự nêu (cha của nút mới, cha mới khi dời) ngoài phạm vi thì 403 `org_out_of_scope`.

use autoxide_kernel::access::{OrgTarget, Principal};
use autoxide_kernel::db::{Col, Queries, TenantKey, TenantTx, is_unique_violation};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Actor, Change, Outbox};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext, root_of};
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::search::{TextSearch, word_key};
use autoxide_kernel::unstable::tenancy::root_immutable;

use uuid::Uuid;

use crate::api::{Unit, UnitStatus};
use crate::config::OrganizationsConfig;
use crate::entity::{Unit as UnitRecord, UnitType};
use crate::events::{self, UnitPlacement, UnitSnapshot, UnitStatusAfter, UnitStatusBefore};
use crate::permissions::{UNITS_MANAGE, UNITS_READ, UNITS_WRITE};

// Phần của `OrgService` tách ra file riêng cho file ngắn (module con thấy được phần riêng tư ở đây).
mod directory;
mod types;
mod widening;

pub(crate) use directory::UnitCounter;

/// Loại của nút gốc; dành riêng, không tạo hay xoá được.
pub(crate) const ROOT_TYPE: &str = "tenant";

const NAME_MAX: usize = 200;
const CODE_MAX: usize = 64;
const REASON_MAX: usize = 500;

pub(crate) type UnitRow = UnitRecord;
pub(crate) type UnitTypeRow = UnitType;

/// Bộ lọc danh sách nút.
#[derive(Debug, Clone, Default)]
pub(crate) struct UnitFilter {
    pub parent_id: Option<Uuid>,
    pub unit_type: Option<String>,
    pub status: Option<String>,
    pub q: Option<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct NewUnit {
    pub parent_id: Uuid,
    pub unit_type: String,
    pub name: String,
    pub code: Option<String>,
}

/// Thay đổi cho một nút; `None` giữ nguyên. `code: Some(None)` xoá mã.
#[derive(Debug, Clone, Default)]
pub(crate) struct UnitChanges {
    pub name: Option<String>,
    pub code: Option<Option<String>>,
}

#[derive(Debug, Clone)]
pub(crate) struct NewUnitType {
    pub code: String,
    pub name: String,
    pub description: String,
}

pub(crate) struct OrgService {
    pub(crate) outbox: Outbox,
    config: OrganizationsConfig,
    /// Cài đặt theo nút mọi module đã khai.
    pub(crate) catalog: autoxide_kernel::unstable::tenancy::OrgSettingCatalog,
    /// Hạn mức số nút theo gói.
    pub(crate) entitlements: autoxide_kernel::unstable::entitlement::EntitlementsHandle,
    /// Hệ cài đặt của kernel: đọc giá trị hiệu lực qua cache, kiểm luật chéo lúc
    /// lưu. `None` chỉ khi app không có module `kernel` (không xảy ra ở app thật).
    pub(crate) settings: Option<autoxide_kernel::unstable::tenancy::SettingSystem>,
}

impl OrgService {
    pub(crate) fn new(
        outbox: Outbox,
        config: OrganizationsConfig,
        catalog: autoxide_kernel::unstable::tenancy::OrgSettingCatalog,
    ) -> Self {
        OrgService { outbox, config, catalog, entitlements: Default::default(), settings: None }
    }

    /// Nút gốc của khách; tạo (cùng loại `tenant`) nếu còn thiếu. Chạy lại được, kể cả hai lời gọi
    /// cùng lúc: bên thua đọc lại dòng bên thắng đã ghi.
    pub(crate) async fn ensure_root(&self, tenant: &TenantContext) -> Result<UnitRow, Error> {
        let root = root_of(tenant.id()).as_uuid();
        let db = tenant.db();
        if let Some(row) = db.read().find::<UnitRow>().filter(UnitRow::ID.eq(root)).one().await? {
            return Ok(row);
        }
        match self.create_root(tenant).await {
            Ok(row) => Ok(row),
            Err(error) => {
                // Bên thua đọc lại trên kết nối ghi (thấy ngay dòng bên thắng vừa ghi), trong một transaction ngắn.
                let transaction = db.begin_write().await?;
                let found =
                    transaction.find::<UnitRow>().filter(UnitRow::ID.eq(root)).one().await?;
                transaction.rollback().await?;
                found.ok_or(error)
            }
        }
    }

    async fn create_root(&self, tenant: &TenantContext) -> Result<UnitRow, Error> {
        let now = now();
        let transaction = tenant.db().begin_write().await?;
        OrgTree::insert_root(&transaction, tenant.id()).await?;
        let has_type = transaction
            .find::<UnitType>()
            .filter(UnitType::CODE.eq(ROOT_TYPE.to_owned()))
            .exists()
            .await?;
        if !has_type {
            let root_type = UnitType {
                tenant_id: TenantKey::new(tenant.id()),
                code: ROOT_TYPE.to_owned(),
                name: "Tenant".to_owned(),
                description: "The root of the organization tree: the tenant itself.".to_owned(),
                created_at: now,
                updated_at: now,
            };
            transaction.insert(root_type).exec().await?;
        }
        let name: String = tenant.name().chars().take(NAME_MAX).collect();
        let row = UnitRow {
            id: root_of(tenant.id()).as_uuid(),
            tenant_id: TenantKey::new(tenant.id()),
            parent_id: None,
            unit_type: ROOT_TYPE.to_owned(),
            search_text: unit_search_text(&name, None),
            name,
            code: None,
            status: UnitStatus::Active.as_str().to_owned(),
            status_reason: None,
            created_by: None,
            created_at: now,
            updated_at: now,
        };
        transaction.insert(row.clone()).exec().await?;
        let event = events::UnitCreated(Change::created(snapshot(&row)));
        self.outbox
            .record(&transaction, tenant, Actor::system(), events::unit_subject(row.id), &event)
            .await?;
        transaction.commit().await?;
        tracing::info!(tenant_id = %tenant.id(), "organization root created");
        Ok(row)
    }

    /// Một trang nút trong phạm vi `organizations.units.read` của người gọi.
    pub(crate) async fn list(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        filter: &UnitFilter,
        page: &PageRequest,
    ) -> Result<Page<UnitRow>, Error> {
        self.ensure_root(tenant).await?;
        let scope = principal.scope(&UNITS_READ, UnitRow::ID, None::<Col<UnitRow, Uuid>>)?;
        let read = tenant.db().read();
        let mut select = read.find::<UnitRow>().filter(scope);
        if let Some(parent) = filter.parent_id {
            select = select.filter(UnitRow::PARENT_ID.eq(Some(parent)));
        }
        if let Some(unit_type) = &filter.unit_type {
            select = select.filter(UnitRow::UNIT_TYPE.eq(unit_type.clone()));
        }
        if let Some(status) = &filter.status {
            if UnitStatus::parse(status).is_none() {
                return Err(Error::validation(vec![invalid_status("status")]));
            }
            select = select.filter(UnitRow::STATUS.eq(status.clone()));
        }
        UNIT_SEARCH.page(select, filter.q.as_deref(), page).await
    }

    /// Nút `id`; ngoài phạm vi đọc thì báo như không có.
    pub(crate) async fn get(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<UnitRow, Error> {
        self.ensure_root(tenant).await?;
        let read = tenant.db().read();
        let row = find(&read, id).await?;
        hidden(principal.require_at(&read, &UNITS_READ, at(id)).await, id)?;
        Ok(row)
    }

    /// Các nút trên `id`, gần nhất trước, gồm gốc.
    pub(crate) async fn ancestors(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Vec<UnitRow>, Error> {
        self.get(tenant, principal, id).await?;
        self.lineage(tenant, OrgId::from_uuid(id)).await
    }

    async fn lineage(&self, tenant: &TenantContext, id: OrgId) -> Result<Vec<UnitRow>, Error> {
        let read = tenant.db().read();
        let ids: Vec<Uuid> = OrgTree::ancestors(&read, tenant.id(), id)
            .await?
            .into_iter()
            .skip(1)
            .map(|org| org.as_uuid())
            .collect();
        let rows = read.find::<UnitRow>().filter(UnitRow::ID.is_in(ids.clone())).all().await?;
        Ok(ids.iter().filter_map(|id| rows.iter().find(|row| row.id == *id).cloned()).collect())
    }

    /// Tạo nút dưới `parent_id`: `active` khi người tạo có `organizations.units.manage` tại cha,
    /// không thì `pending` (chờ duyệt; chưa ghi dữ liệu được).
    pub(crate) async fn create(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        input: NewUnit,
    ) -> Result<UnitRow, Error> {
        // Hạn mức số nút: giữ chỗ TRƯỚC transaction của module, lỗi thì trả lại. Giữ cả
        // chỗ chung lẫn chỗ theo loại nút (`organizations.units.<loại>`).
        let id = OrgId::from_uuid(Uuid::now_v7());
        let reference = unit_reference(id.as_uuid());
        let unit_type = input.unit_type.clone();
        self.hold(tenant, &unit_type, &reference).await?;
        match self.insert_unit(tenant, principal, input, id).await {
            Ok(row) => {
                self.keep(tenant, &unit_type, &reference).await?;
                Ok(row)
            }
            Err(error) => {
                self.give_back(tenant, &unit_type, &reference).await?;
                Err(error)
            }
        }
    }

    /// Giữ chỗ hạn mức cho một nút loại `unit_type`: chỗ chung rồi chỗ theo loại; loại hết chỗ thì
    /// trả lại chỗ chung.
    async fn hold(
        &self,
        tenant: &TenantContext,
        unit_type: &str,
        reference: &str,
    ) -> Result<(), Error> {
        let entitlements = &self.entitlements;
        entitlements.reserve(tenant.id(), &UNITS_LIMIT, 1, reference).await?;
        let part =
            entitlements.reserve_part(tenant.id(), &UNITS_LIMIT, unit_type, 1, reference).await;
        if let Err(error) = part {
            entitlements.release(tenant.id(), &UNITS_LIMIT, reference).await?;
            return Err(error);
        }
        Ok(())
    }

    /// Chỗ đã giữ thành vĩnh viễn (nút đã ghi).
    async fn keep(
        &self,
        tenant: &TenantContext,
        unit_type: &str,
        reference: &str,
    ) -> Result<(), Error> {
        self.entitlements.confirm(tenant.id(), &UNITS_LIMIT, reference).await?;
        self.entitlements.confirm_part(tenant.id(), &UNITS_LIMIT, unit_type, reference).await
    }

    /// Trả lại chỗ (ghi hỏng, hay nút bị lưu trữ).
    async fn give_back(
        &self,
        tenant: &TenantContext,
        unit_type: &str,
        reference: &str,
    ) -> Result<(), Error> {
        self.entitlements.release(tenant.id(), &UNITS_LIMIT, reference).await?;
        self.entitlements.release_part(tenant.id(), &UNITS_LIMIT, unit_type, reference).await
    }

    async fn insert_unit(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        input: NewUnit,
        id: OrgId,
    ) -> Result<UnitRow, Error> {
        let (name, code) = check_unit(Some(&input.name), Some(input.code.as_deref()))?;
        let name = name.unwrap_or_default();
        let code = code.flatten();
        self.ensure_root(tenant).await?;
        let parent = OrgId::from_uuid(input.parent_id);
        let transaction = tenant.db().begin_write().await?;
        OrgTree::lock(&transaction, tenant.id()).await?;
        // `_unlocked`: dòng gốc đã khoá độc quyền ở câu trên (xem đầu file), nên khoá chia sẻ lại nó và nhánh cha chỉ
        // tốn thêm một câu mà không đổi gì.
        principal
            .require_write_at_unlocked(&transaction, &UNITS_WRITE, at(input.parent_id))
            .await?;
        if input.unit_type == ROOT_TYPE {
            return Err(Error::validation(vec![FieldError::new(
                "unit_type",
                "reserved",
                "`tenant` is the type of the root unit only; choose another type",
            )]));
        }
        find_type(&transaction, &input.unit_type).await?;
        let approved =
            principal.require_at(&transaction, &UNITS_MANAGE, at(input.parent_id)).await.is_ok();
        OrgTree::insert(&transaction, tenant.id(), id, parent, self.config.max_depth).await?;
        let status = if approved { UnitStatus::Active } else { UnitStatus::Pending };
        if !approved {
            OrgTree::set_writable(&transaction, tenant.id(), id, false).await?;
        }
        let now = now();
        let row = UnitRow {
            id: id.as_uuid(),
            tenant_id: TenantKey::new(tenant.id()),
            parent_id: Some(input.parent_id),
            unit_type: input.unit_type,
            search_text: unit_search_text(&name, code.as_deref()),
            name,
            code: code.clone(),
            status: status.as_str().to_owned(),
            status_reason: None,
            created_by: Some(principal.user_id()),
            created_at: now,
            updated_at: now,
        };
        transaction
            .insert(row.clone())
            .exec()
            .await
            .map_err(|error| code_conflict(error, code.as_deref()))?;
        let event = events::UnitCreated(Change::created(snapshot(&row)));
        self.outbox
            .record(
                &transaction,
                tenant,
                Actor::from(principal),
                events::unit_subject(row.id),
                &event,
            )
            .await?;
        transaction.commit().await?;
        tracing::info!(unit_id = %row.id, status = status.as_str(), "organization unit created");
        Ok(row)
    }

    /// Đổi tên hay mã của nút `id`. `expected`: `updated_at` người gọi đã đọc (`If-Match`).
    pub(crate) async fn update(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        changes: UnitChanges,
        expected: Option<Timestamp>,
    ) -> Result<UnitRow, Error> {
        let (name, code) =
            check_unit(changes.name.as_deref(), changes.code.as_ref().map(|code| code.as_deref()))?;
        let transaction = tenant.db().begin_write().await?;
        // Khoá dòng ngay khi đọc: `search_text` ghép tên và mã, một bên có thể lấy từ `before`; không khoá thì trên
        // Postgres đổi tên và đổi mã song song ghi đè `search_text` của nhau.
        let before = transaction
            .find::<UnitRow>()
            .filter(UnitRow::ID.eq(id))
            .for_update()
            .one()
            .await?
            .ok_or_else(|| not_found(id))?;
        hidden(principal.require_at(&transaction, &UNITS_WRITE, at(id)).await, id)?;
        principal.require_write_at(&transaction, &UNITS_WRITE, at(id)).await?;
        // Chỉ ghi cột lệnh này đổi (không ghi lại cả dòng đã đọc).
        let mut update = transaction
            .update::<UnitRow>()
            .set(UnitRow::UPDATED_AT, now())
            .filter(UnitRow::ID.eq(id));
        if let Some(name) = &name {
            update = update.set(UnitRow::NAME, name.clone());
        }
        if let Some(code) = &code {
            update = update.set(UnitRow::CODE, code.clone());
        }
        if name.is_some() || code.is_some() {
            let new_name = name.as_deref().unwrap_or(&before.name);
            let new_code = code.as_ref().map_or(before.code.as_deref(), Option::as_deref);
            update = update.set(UnitRow::SEARCH_TEXT, unit_search_text(new_name, new_code));
        }
        if let Some(expected) = expected {
            update = update.filter(UnitRow::UPDATED_AT.eq(expected));
        }
        let changed = update
            .returning()
            .await
            .map_err(|error| code_conflict(error, code.clone().flatten().as_deref()))?;
        let after = changed.into_iter().next().ok_or_else(autoxide_kernel::version::changed)?;
        let change = Change::updated(snapshot(&before), snapshot(&after));
        self.outbox
            .record(
                &transaction,
                tenant,
                Actor::from(principal),
                events::unit_subject(id),
                &events::UnitUpdated(change),
            )
            .await?;
        transaction.commit().await?;
        Ok(after)
    }

    /// Dời nút `id` (cùng cả nhánh) sang dưới `parent_id`. Cần `organizations.units.write` tại nút
    /// và tại cha mới; cả hai phải ghi được.
    pub(crate) async fn relocate(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        parent_id: Uuid,
    ) -> Result<UnitRow, Error> {
        // Dời nhánh đổi giá trị kế thừa của mọi cài đặt theo nút, kể cả cài đặt nới kiểm soát (`needs_step_up`, vd "người
        // thứ hai duyệt"): có cài đặt như vậy thì dời cũng đòi phiên vừa xác nhận lại, như đặt thẳng giá trị.
        if self.catalog.iter().any(|setting| setting.requires_step_up()) {
            principal.require_fresh(&UNITS_WRITE)?;
        }
        let transaction = tenant.db().begin_write().await?;
        OrgTree::lock(&transaction, tenant.id()).await?;
        let before = find(&transaction, id).await?;
        hidden(principal.require_at(&transaction, &UNITS_WRITE, at(id)).await, id)?;
        principal.require_write_at_unlocked(&transaction, &UNITS_WRITE, at(id)).await?;
        principal.require_write_at_unlocked(&transaction, &UNITS_WRITE, at(parent_id)).await?;
        let (unit, parent) = (OrgId::from_uuid(id), OrgId::from_uuid(parent_id));
        widening::require_no_widening(&transaction, tenant, principal, unit, parent).await?;
        // Dời nhánh làm đổi giá trị kế thừa của cài đặt module canh bằng permission riêng (vd ngưỡng chênh lệch tiền két):
        // người dời cũng phải có permission đó ở nhánh dời đi và ở nút cha mới — như tự đặt giá trị ở đó. Chỉ khi giá
        // trị thật sự đổi: nút tự đặt giá trị (cả nhánh theo nút) hay hai nút cha cùng giá trị thì dời không đổi gì.
        for setting in self.catalog.iter() {
            let Some(guard) = setting.guard() else { continue };
            if self
                .inherited_changes(tenant, id, before.parent_id, parent_id, setting.key())
                .await?
            {
                principal.require_write_at_unlocked(&transaction, guard, at(id)).await?;
                principal.require_write_at_unlocked(&transaction, guard, at(parent_id)).await?;
            }
        }
        OrgTree::move_subtree(
            &transaction,
            tenant.id(),
            OrgId::from_uuid(id),
            OrgId::from_uuid(parent_id),
            self.config.max_depth,
        )
        .await?;
        let after = transaction
            .update::<UnitRow>()
            .set(UnitRow::PARENT_ID, Some(parent_id))
            .set(UnitRow::UPDATED_AT, now())
            .filter(UnitRow::ID.eq(id))
            .returning()
            .await?
            .into_iter()
            .next()
            .ok_or_else(|| not_found(id))?;
        let change = Change::updated(
            UnitPlacement { org_id: before.id, parent_id: before.parent_id },
            UnitPlacement { org_id: after.id, parent_id: after.parent_id },
        );
        self.outbox
            .record(
                &transaction,
                tenant,
                Actor::from(principal),
                events::unit_subject(id),
                &events::UnitMoved(change),
            )
            .await?;
        transaction.commit().await?;
        // Chuỗi tổ tiên đã đổi: bỏ cache cài đặt theo cây của khách.
        if let Some(settings) = &self.settings {
            settings.changed(tenant.id());
        }
        Ok(after)
    }

    /// Đổi trạng thái nút `id`. Chuyển hợp lệ: `pending → active`, `active ↔ suspended`,
    /// `active / suspended → archived`, `archived → active`. Gốc không đổi được.
    pub(crate) async fn change_status(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        status: &str,
        reason: Option<String>,
    ) -> Result<UnitRow, Error> {
        // Hạn mức số nút đếm nút không lưu trữ: bỏ lưu trữ giữ chỗ trước, lưu trữ trả lại sau.
        let reference = unit_reference(id);
        // Chỉ `archived → active` là bỏ lưu trữ: đích khác từ nút đang lưu trữ sẽ bị `set_status` từ chối nên không
        // giữ chỗ (nếu giữ, hết hạn mức sẽ báo `limit_exceeded` thay vì `invalid_transition`).
        let reviving = status == UnitStatus::Active.as_str();
        let revived = match reviving {
            false => None,
            // Bản mới nhất, không phải bản sao đọc có thể trễ: trễ thì nút vừa lưu trữ / vừa bỏ lưu trữ bị xét sai trạng
            // thể, giữ chỗ hạn mức thừa hay thiếu.
            true => find(&tenant.db().read_latest(), id)
                .await
                .ok()
                .filter(|row| row.status == UnitStatus::Archived.as_str())
                .map(|row| row.unit_type),
        };
        if revived.is_some() {
            // Người gọi không có quyền / lệnh sai bị từ chối trước khi đụng hạn mức: không để họ giữ (rồi trả) chỗ
            // chung mã với một lệnh hợp lệ đang chạy, cũng không để lỗi hạn mức che lỗi quyền.
            self.precheck_status(tenant, principal, id, status, reason.as_deref()).await?;
        }
        if let Some(unit_type) = &revived {
            self.hold(tenant, unit_type, &reference).await?;
        }
        let changed = self.set_status(tenant, principal, id, status, reason).await;
        match (&changed, &revived) {
            (Ok(_), Some(unit_type)) => self.keep(tenant, unit_type, &reference).await?,
            (Err(_), Some(unit_type)) => {
                // Hai lệnh bỏ lưu trữ cùng lúc dùng chung một mã giữ chỗ: bên thua lỗi (đã `active`) không được trả
                // chỗ mà bên thắng vừa giữ. Chỉ trả khi nút vẫn đang lưu trữ, tức không lệnh nào đổi được nó.
                let still_archived = find(&tenant.db().read_latest(), id)
                    .await
                    .is_ok_and(|row| row.status == UnitStatus::Archived.as_str());
                if still_archived {
                    self.give_back(tenant, unit_type, &reference).await?;
                }
            }
            (Ok(row), None) if row.status == UnitStatus::Archived.as_str() => {
                self.give_back(tenant, &row.unit_type, &reference).await?;
            }
            _ => {}
        }
        changed
    }

    /// Kiểm đầu vào, quyền và chuyển trạng thái trong `transaction` (đã khoá cây); trả dòng nút trước khi đổi.
    async fn check_status_change(
        transaction: &TenantTx,
        principal: &Principal,
        id: Uuid,
        status: &str,
        reason: Option<&str>,
    ) -> Result<(UnitRow, UnitStatus, Option<String>), Error> {
        let mut problems = Vec::new();
        let target = UnitStatus::parse(status);
        if target.is_none() {
            problems.push(invalid_status("status"));
        }
        let reason = reason.map(str::trim).map(str::to_owned).filter(|reason| !reason.is_empty());
        if reason.as_ref().is_some_and(|reason| reason.chars().count() > REASON_MAX) {
            problems.push(too_long("reason", REASON_MAX));
        }
        let Some(target) = target.filter(|_| problems.is_empty()) else {
            return Err(Error::validation(problems));
        };
        let before = find(transaction, id).await?;
        hidden(principal.require_at(transaction, &UNITS_READ, at(id)).await, id)?;
        principal.require_at(transaction, &UNITS_MANAGE, at(id)).await?;
        if before.parent_id.is_none() {
            return Err(root_immutable());
        }
        let current = UnitStatus::parse(&before.status).unwrap_or(UnitStatus::Pending);
        let allowed = matches!(
            (current, target),
            (UnitStatus::Pending, UnitStatus::Active)
                | (UnitStatus::Active, UnitStatus::Suspended)
                | (UnitStatus::Suspended, UnitStatus::Active)
                | (UnitStatus::Active | UnitStatus::Suspended, UnitStatus::Archived)
                | (UnitStatus::Archived, UnitStatus::Active)
        );
        if !allowed {
            return Err(Error::conflict(
                "organizations.invalid_transition",
                "A unit cannot go from `{from}` to `{to}`. Allowed: pending → active, active ↔ \
                 suspended, active or suspended → archived, archived → active.",
            )
            .with_param("from", current.as_str())
            .with_param("to", target.as_str()));
        }
        Ok((before, target, reason))
    }

    /// Chạy các kiểm tra của `set_status` mà không ghi gì (transaction ghi rồi bỏ).
    async fn precheck_status(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        status: &str,
        reason: Option<&str>,
    ) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        OrgTree::lock(&transaction, tenant.id()).await?;
        Self::check_status_change(&transaction, principal, id, status, reason).await?;
        Ok(())
    }

    async fn set_status(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        status: &str,
        reason: Option<String>,
    ) -> Result<UnitRow, Error> {
        let transaction = tenant.db().begin_write().await?;
        OrgTree::lock(&transaction, tenant.id()).await?;
        let (before, target, reason) =
            Self::check_status_change(&transaction, principal, id, status, reason.as_deref())
                .await?;
        OrgTree::set_writable(
            &transaction,
            tenant.id(),
            OrgId::from_uuid(id),
            target == UnitStatus::Active,
        )
        .await?;
        let after = transaction
            .update::<UnitRow>()
            .set(UnitRow::STATUS, target.as_str().to_owned())
            .set(UnitRow::STATUS_REASON, reason)
            .set(UnitRow::UPDATED_AT, now())
            .filter(UnitRow::ID.eq(id))
            .returning()
            .await?
            .into_iter()
            .next()
            .ok_or_else(|| not_found(id))?;
        let change = events::UnitStatusChanged {
            before: UnitStatusBefore { org_id: before.id, status: before.status.clone() },
            after: UnitStatusAfter {
                org_id: after.id,
                status: after.status.clone(),
                reason: after.status_reason.clone(),
            },
        };
        self.outbox
            .record(&transaction, tenant, Actor::from(principal), events::unit_subject(id), &change)
            .await?;
        transaction.commit().await?;
        tracing::info!(unit_id = %id, status = target.as_str(), "organization unit status changed");
        Ok(after)
    }
}

/// Tìm toàn văn trong danh sách nút: theo từ / đầu từ của tên và mã, xếp theo mức khớp, trang keyset.
const UNIT_SEARCH: TextSearch<UnitRow> = TextSearch::new(UnitRow::SEARCH_TEXT, UnitRow::ID);

/// Dạng tìm của một nút: tên và mã (người dùng hay gõ mã cửa hàng).
fn unit_search_text(name: &str, code: Option<&str>) -> String {
    word_key(&format!("{name} {}", code.unwrap_or_default()))
}

pub(crate) fn to_unit(row: &UnitRow) -> Unit {
    Unit {
        id: OrgId::from_uuid(row.id),
        parent_id: row.parent_id.map(OrgId::from_uuid),
        unit_type: row.unit_type.clone(),
        name: row.name.clone(),
        code: row.code.clone(),
        status: UnitStatus::parse(&row.status).unwrap_or(UnitStatus::Pending),
    }
}

fn at(id: Uuid) -> OrgTarget {
    OrgTarget::new(OrgId::from_uuid(id), None)
}

// `H: Queries`: handle đọc hay transaction ghi của khách — handle tự lọc theo khách.
async fn find<H: Queries>(handle: &H, id: Uuid) -> Result<UnitRow, Error>
where
    autoxide_kernel::db::Tenant: autoxide_kernel::db::AcceptedBy<H::Access>,
{
    handle.find::<UnitRow>().filter(UnitRow::ID.eq(id)).one().await?.ok_or_else(|| not_found(id))
}

async fn find_type<H: Queries>(handle: &H, code: &str) -> Result<UnitTypeRow, Error>
where
    autoxide_kernel::db::Tenant: autoxide_kernel::db::AcceptedBy<H::Access>,
{
    handle
        .find::<UnitType>()
        .filter(UnitType::CODE.eq(code.to_owned()))
        .one()
        .await?
        .ok_or_else(|| type_not_found(code))
}

fn type_not_found(code: &str) -> Error {
    Error::not_found(
        "organizations.unit_type_not_found",
        "There is no unit type `{code}`; see `GET /api/v1/organizations/unit-types`.",
    )
    .with_param("code", code)
}

/// Nút ngoài phạm vi báo như không có — không lộ nút tồn tại.
fn hidden(result: Result<(), Error>, id: Uuid) -> Result<(), Error> {
    result.map_err(|error| if error.code() == "org_out_of_scope" { not_found(id) } else { error })
}

pub(crate) fn not_found(id: Uuid) -> Error {
    Error::not_found("organizations.unit_not_found", "There is no organization unit `{id}`.")
        .with_param("id", id)
}

fn code_conflict(error: Error, code: Option<&str>) -> Error {
    if !is_unique_violation(&error) {
        return error;
    }
    Error::conflict(
        "organizations.unit_code_taken",
        "The code `{code}` is already used by another unit. Choose another code.",
    )
    .with_param("code", code.unwrap_or_default())
}

fn invalid_status(field: &str) -> FieldError {
    FieldError::new(field, "one_of", "must be one of `pending`, `active`, `suspended`, `archived`")
}

fn too_long(field: &str, max: usize) -> FieldError {
    FieldError::new(field, "length", "must be at most {max} characters long").with_param("max", max)
}

fn length(field: &str, max: usize) -> FieldError {
    FieldError::new(field, "length", "must be 1 to {max} characters, not only spaces")
        .with_param("max", max)
}

/// Tên và mã đã kiểm: `None` là không đổi; mã `Some(None)` là xoá.
type CheckedUnit = (Option<String>, Option<Option<String>>);

/// Kiểm tên (1–200 ký tự) và mã (1–64 ký tự, hay `None` để xoá); trường `None` bỏ qua. Mọi lỗi
/// báo một lần. Trả giá trị đã bỏ khoảng trắng hai đầu.
fn check_unit(name: Option<&str>, code: Option<Option<&str>>) -> Result<CheckedUnit, Error> {
    let mut problems = Vec::new();
    let name = name.map(str::trim);
    if name.is_some_and(|name| !(1..=NAME_MAX).contains(&name.chars().count())) {
        problems.push(length("name", NAME_MAX));
    }
    let code = code.map(|code| code.map(str::trim));
    if let Some(Some(code)) = code
        && !(1..=CODE_MAX).contains(&code.chars().count())
    {
        problems.push(length("code", CODE_MAX));
    }
    if !problems.is_empty() {
        return Err(Error::validation(problems));
    }
    Ok((name.map(str::to_owned), code.map(|code| code.map(str::to_owned))))
}

/// `org_id`: chính nút này (event của một nút thuộc nhánh của nút đó và các nút cha).
fn snapshot(row: &UnitRow) -> UnitSnapshot {
    UnitSnapshot {
        org_id: row.id,
        parent_id: row.parent_id,
        unit_type: row.unit_type.clone(),
        name: row.name.clone(),
        code: row.code.clone(),
        status: row.status.clone(),
    }
}

/// Bây giờ, cắt tới micro giây: hai database trả cùng một giá trị.
fn now() -> Timestamp {
    Timestamp::now()
}

/// Hạn mức số nút tổ chức: mọi nút trừ gốc, trừ nút đã lưu trữ.
pub(crate) const UNITS_LIMIT: autoxide_kernel::unstable::entitlement::Limit =
    autoxide_kernel::unstable::entitlement::Limit::count(
        "organizations.units",
        "Organization units a tenant can have, besides its root (archived units do not count).",
    )
    // Gói đặt thêm được mức theo loại nút: `organizations.units.<loại>`.
    .per("unit type");

/// Mã giữ chỗ hạn mức của nút `id`.
fn unit_reference(id: Uuid) -> String {
    format!("organizations.unit:{id}")
}
