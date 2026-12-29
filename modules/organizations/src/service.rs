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
use autoxide_kernel::db::{Col, Executor, Queries, TenantKey, is_unique_violation};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Actor, Change, Outbox};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::search::{TextSearch, word_key};
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext, root_of};
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::tenancy::root_immutable;

use uuid::Uuid;

use autoxide_address::api::AddressInput;

use crate::api::{Unit, UnitStatus};
use crate::config::OrganizationsConfig;
use crate::entity::{Unit as UnitRecord, UnitType};
use crate::events::{self, UnitPlacement, UnitSnapshot};
use crate::permissions::{UNITS_MANAGE, UNITS_READ, UNITS_WRITE};

// Phần của `OrgService` tách ra file riêng cho file ngắn (module con thấy được phần riêng tư ở đây).
mod address;
mod directory;
mod quota;
mod status;
mod types;
mod widening;

pub(crate) use address::stored as stored_address;
pub(crate) use directory::UnitCounter;
pub(crate) use quota::UNITS_LIMIT;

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
    /// Mọi nút trong nhánh dưới nút này (mọi độ sâu, không gồm chính nó).
    pub under: Option<Uuid>,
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
    pub address: Option<AddressInput>,
}

/// Thay đổi cho một nút; `None` giữ nguyên. `code: Some(None)` xoá mã.
#[derive(Debug, Clone, Default)]
pub(crate) struct UnitChanges {
    pub name: Option<String>,
    pub code: Option<Option<String>>,
    /// Mã loại nút mới.
    pub unit_type: Option<String>,
    /// Địa chỉ mới.
    pub address: Option<AddressInput>,
    /// Bỏ địa chỉ (không cùng `address`).
    pub remove_address: bool,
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
    /// Hạn mức số nút của khách.
    pub(crate) entitlements: autoxide_kernel::unstable::entitlement::EntitlementsHandle,
    /// Hệ cài đặt của kernel: đọc giá trị hiệu lực qua cache, kiểm luật chéo lúc
    /// lưu. `None` chỉ khi app không có module `kernel` (không xảy ra ở app thật).
    pub(crate) settings: Option<autoxide_kernel::unstable::tenancy::SettingSystem>,
    /// Kiểm địa chỉ của nút (module `address`); `None`: app không có module đó, nút không nhận địa chỉ.
    pub(crate) addresses: Option<std::sync::Arc<dyn autoxide_address::api::AdministrativeUnits>>,
    /// Tra quyền đầy đủ của một người, để API key hẹp quyền không dời được nút mà chính người đó không được dời.
    pub(crate) recheck: Option<autoxide_kernel::access::Recheck>,
    /// Khách đã biết chắc có nút gốc. Gốc không bao giờ bị xoá nên chỉ cần hỏi database một lần mỗi
    /// khách mỗi lần chạy; mọi lượt list/get sau đó khỏi tốn thêm một query. Cố ý không giới hạn cỡ: mỗi khách
    /// chỉ thêm một UUID (16 byte), nên tập lớn dần theo số khách chứ không theo lưu lượng.
    rooted: std::sync::Mutex<std::collections::HashSet<Uuid>>,
}

impl OrgService {
    pub(crate) fn new(
        outbox: Outbox,
        config: OrganizationsConfig,
        catalog: autoxide_kernel::unstable::tenancy::OrgSettingCatalog,
    ) -> Self {
        OrgService {
            outbox,
            config,
            catalog,
            entitlements: Default::default(),
            settings: None,
            addresses: None,
            recheck: None,
            rooted: Default::default(),
        }
    }

    /// Nút gốc của khách; tạo (cùng loại `tenant`) nếu còn thiếu. Chạy lại được, kể cả hai lời gọi
    /// cùng lúc: bên thua đọc lại dòng bên thắng đã ghi.
    pub(crate) async fn ensure_root(&self, tenant: &TenantContext) -> Result<UnitRow, Error> {
        let root = root_of(tenant.id()).as_uuid();
        let db = tenant.db();
        if let Some(row) = db.read().find::<UnitRow>().filter(UnitRow::ID.eq(root)).one().await? {
            self.mark_rooted(root);
            return Ok(row);
        }
        match self.create_root(tenant).await {
            Ok(row) => {
                self.mark_rooted(root);
                Ok(row)
            }
            Err(error) => {
                // Bên thua đọc lại trên kết nối ghi (thấy ngay dòng bên thắng vừa ghi), trong một transaction ngắn.
                let transaction = db.begin_write().await?;
                let found =
                    transaction.find::<UnitRow>().filter(UnitRow::ID.eq(root)).one().await?;
                transaction.rollback().await?;
                let row = found.ok_or(error)?;
                self.mark_rooted(root);
                Ok(row)
            }
        }
    }

    fn mark_rooted(&self, root: Uuid) {
        // Khoá bị nhiễm (thread khác panic) thì bỏ qua cache: chỉ mất tối ưu, không sai kết quả.
        if let Ok(mut set) = self.rooted.lock() {
            set.insert(root);
        }
    }

    /// Dùng ở đường đọc: gốc đã biết là có thì khỏi query; còn lại như `ensure_root`.
    pub(crate) async fn ensure_root_cached(&self, tenant: &TenantContext) -> Result<(), Error> {
        let root = root_of(tenant.id()).as_uuid();
        if self.rooted.lock().is_ok_and(|set| set.contains(&root)) {
            return Ok(());
        }
        self.ensure_root(tenant).await.map(|_| ())
    }

    async fn create_root(&self, tenant: &TenantContext) -> Result<UnitRow, Error> {
        let now = Timestamp::now();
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
            quota_slot: None,
            type_slot: None,
            address: None,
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
        self.ensure_root_cached(tenant).await?;
        let scope = principal.scope(&UNITS_READ, UnitRow::ID, None::<Col<UnitRow, Uuid>>)?;
        let read = tenant.db().read();
        let mut select = read.find::<UnitRow>().filter(scope);
        if let Some(parent) = filter.parent_id {
            select = select.filter(UnitRow::PARENT_ID.eq(Some(parent)));
        }
        if let Some(under) = filter.under {
            // Một subquery có index trên bảng closure của cây (kernel), không đi từng tầng. Nút ngoài phạm vi đọc: phạm vi
            // ở trên đã lọc, nên không lộ nút nào (nút không đọc được cho trang rỗng, như `parent_id`).
            select = select
                .filter(OrgTree::subtree(tenant, &[OrgId::from_uuid(under)], UnitRow::ID))
                .filter(UnitRow::ID.ne(under));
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
        self.ensure_root_cached(tenant).await?;
        visible(&tenant.db().read(), principal, id).await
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
        let (address, problems) = self.check_address(input.address.clone(), false).await?;
        let checked =
            check_unit(Some(&input.name), Some(input.code.as_deref()), None, address, problems)?;
        self.ensure_root_cached(tenant).await?;
        // Kiểm quyền và loại nút TRƯỚC khi giữ chỗ: người không được tạo không chiếm chỗ của người khác, và lỗi hạn mức
        // không che lỗi quyền (cũng không cho họ biết khách đã hết chỗ). Không khoá, trên bản mới nhất; transaction ghi
        // kiểm lại dưới khoá.
        let latest = tenant.db().read_latest();
        principal.require_write_at_unlocked(&latest, &UNITS_WRITE, at(input.parent_id)).await?;
        if input.unit_type == ROOT_TYPE {
            return Err(Error::validation(vec![root_type_reserved()]));
        }
        find_type(&latest, &input.unit_type).await?;
        // Hạn mức số nút: giữ chỗ TRƯỚC transaction của module, lỗi thì trả lại. Giữ cả
        // chỗ chung lẫn chỗ theo loại nút (`organizations.units.<loại>`).
        let id = OrgId::from_uuid(Uuid::now_v7());
        let reference = quota::slot_reference(id.as_uuid(), None);
        let unit_type = input.unit_type.clone();
        self.hold(tenant, &unit_type, &reference).await?;
        let created = self.insert_unit(tenant, principal, input, checked, id).await;
        let settled = match &created {
            Ok(_) => self.keep(tenant, &unit_type, &reference).await,
            Err(_) => self.give_back(tenant, &unit_type, &reference).await,
        };
        quota::after_write(tenant, id.as_uuid(), settled);
        created
    }

    async fn insert_unit(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        input: NewUnit,
        checked: CheckedUnit,
        id: OrgId,
    ) -> Result<UnitRow, Error> {
        let name = checked.name.unwrap_or_default();
        let code = checked.code.flatten();
        let parent = OrgId::from_uuid(input.parent_id);
        let transaction = tenant.db().begin_write().await?;
        OrgTree::lock(&transaction, tenant.id()).await?;
        // `_unlocked`: dòng gốc đã khoá độc quyền ở câu trên (xem đầu file), nên khoá chia sẻ lại nó và nhánh cha chỉ
        // tốn thêm một câu mà không đổi gì.
        principal
            .require_write_at_unlocked(&transaction, &UNITS_WRITE, at(input.parent_id))
            .await?;
        find_type(&transaction, &input.unit_type).await?;
        let approved =
            principal.require_at(&transaction, &UNITS_MANAGE, at(input.parent_id)).await.is_ok();
        OrgTree::insert(&transaction, tenant.id(), id, parent, self.config.max_depth).await?;
        let status = if approved { UnitStatus::Active } else { UnitStatus::Pending };
        if !approved {
            OrgTree::set_writable(&transaction, tenant.id(), id, false).await?;
        }
        let now = Timestamp::now();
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
            // Chỗ giữ lúc tạo: mã `organizations.unit:<id>` (xem `quota`).
            quota_slot: None,
            type_slot: None,
            address: checked.address.flatten(),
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

    /// Đổi tên, mã hay loại của nút `id`. `expected`: `updated_at` người gọi đã đọc (`If-Match`).
    ///
    /// Đổi loại: hạn mức chung không đổi; chỗ theo loại mới giữ TRƯỚC transaction (hết chỗ thì từ chối), đổi trong
    /// transaction, rồi xác nhận chỗ loại mới và trả chỗ loại cũ (`quota`).
    pub(crate) async fn update(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        changes: UnitChanges,
        expected: Option<Timestamp>,
    ) -> Result<UnitRow, Error> {
        let (address, problems) =
            self.check_address(changes.address, changes.remove_address).await?;
        let checked = check_unit(
            changes.name.as_deref(),
            changes.code.as_ref().map(|code| code.as_deref()),
            changes.unit_type.as_deref(),
            address,
            problems,
        )?;
        let held = match &checked.unit_type {
            Some(unit_type) => self.hold_retype(tenant, principal, id, unit_type).await?,
            None => None,
        };
        let written =
            self.write_update(tenant, principal, id, checked, expected, held.as_ref()).await;
        if let Some(held) = &held {
            let change = written.as_ref().ok().map(|(before, after)| (before, after));
            quota::after_write(tenant, id, self.settle_retype(tenant, held, change).await);
        }
        written.map(|(_, after)| after)
    }

    /// Transaction ghi của `update`; trả nút trước và sau.
    async fn write_update(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        checked: CheckedUnit,
        expected: Option<Timestamp>,
        held: Option<&quota::Held>,
    ) -> Result<(UnitRow, UnitRow), Error> {
        let CheckedUnit { name, code, unit_type, address } = checked;
        let transaction = tenant.db().begin_write().await?;
        // Thứ tự khoá như mọi lệnh đổi cây: dòng gốc của khách TRƯỚC, dòng nút sau. Khoá dòng nút trước rồi mới khoá
        // (chia sẻ) dòng gốc trong `require_write_at` thì trên Postgres lệnh đổi tên và lệnh đổi loại (khoá gốc độc quyền
        // trước) cùng nút chờ nhau thành deadlock.
        // Không đọc cũng không ghi được nút: 404 (không lộ nút có tồn tại); đọc được mà không ghi được: 403 của bước kiểm
        // ghi dưới.
        seen_or_hidden(principal, &transaction, id).await?;
        if unit_type.is_some() {
            // Đổi loại kiểm loại đích có trong khách: khoá cây như lệnh thêm nút, để lệnh xoá loại (đếm nút dùng loại
            // trong cùng khoá) không xoá loại mà nút sắp mang. `_unlocked`: dòng gốc vừa khoá độc quyền (xem đầu file).
            OrgTree::lock(&transaction, tenant.id()).await?;
            principal.require_write_at_unlocked(&transaction, &UNITS_WRITE, at(id)).await?;
        } else {
            principal.require_write_at(&transaction, &UNITS_WRITE, at(id)).await?;
        }
        // Khoá dòng ngay khi đọc: `search_text` ghép tên và mã, một bên có thể lấy từ `before`; không khoá thì trên
        // Postgres đổi tên và đổi mã song song ghi đè `search_text` của nhau.
        let before = transaction
            .find::<UnitRow>()
            .filter(UnitRow::ID.eq(id))
            .for_update()
            .one()
            .await?
            .ok_or_else(|| not_found(id))?;
        // Chỉ ghi cột lệnh này đổi (không ghi lại cả dòng đã đọc).
        let mut update = transaction
            .update::<UnitRow>()
            .set(UnitRow::UPDATED_AT, Timestamp::now())
            .filter(UnitRow::ID.eq(id));
        if let Some(unit_type) = unit_type.filter(|unit_type| *unit_type != before.unit_type) {
            if before.parent_id.is_none() {
                return Err(root_immutable());
            }
            find_type(&transaction, &unit_type).await?;
            if quota::counted(&before) {
                // Nút đang được tính: phải có chỗ vừa giữ cho đúng loại này; dòng nút nhớ lần giữ đó.
                let held = held.filter(|held| held.unit_type == unit_type);
                let Some(held) = held else { return Err(quota::unit_changed(id)) };
                update = update.set(UnitRow::TYPE_SLOT, Some(held.slot));
            }
            update = update.set(UnitRow::UNIT_TYPE, unit_type);
        }
        if let Some(name) = &name {
            update = update.set(UnitRow::NAME, name.clone());
        }
        if let Some(code) = &code {
            update = update.set(UnitRow::CODE, code.clone());
        }
        if let Some(address) = address {
            update = update.set(UnitRow::ADDRESS, address);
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
        Ok((before, after))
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
        // Ngoài transaction: hỏi module tài khoản, không giữ khoá cây trong lúc đó.
        let person = widening::person_behind(self.recheck.as_ref(), tenant, principal).await?;
        let transaction = tenant.db().begin_write().await?;
        OrgTree::lock(&transaction, tenant.id()).await?;
        let before = find(&transaction, id).await?;
        // Như `write_update`: 404 khi không đọc cũng không ghi được, 403 theo quyền ghi.
        seen_or_hidden(principal, &transaction, id).await?;
        principal.require_write_at_unlocked(&transaction, &UNITS_WRITE, at(id)).await?;
        principal.require_write_at_unlocked(&transaction, &UNITS_WRITE, at(parent_id)).await?;
        let (unit, parent) = (OrgId::from_uuid(id), OrgId::from_uuid(parent_id));
        for whose in [Some(principal), person.as_ref()].into_iter().flatten() {
            widening::require_no_widening(&transaction, tenant, whose, unit, parent).await?;
        }
        // Dời nhánh đổi giá trị kế thừa của cài đặt nới kiểm soát (`needs_step_up`, vd "người thứ hai duyệt"): chỉ khi
        // giá trị thật sự đổi thì dời cũng đòi phiên vừa xác nhận lại (API key không làm được), như đặt thẳng giá trị;
        // dời không chạm cài đặt nào như vậy thì key, agent vẫn dời được.
        // Đọc trong transaction này sau khoá cài đặt (thứ tự khoá: cây rồi cài đặt), không qua cache hay bản sao: máy khác
        // vừa đặt cài đặt cần step-up thì quyết theo giá trị mới.
        let moved = (id, before.parent_id, parent_id);
        let watched = self.has_cross_rules()
            || self
                .catalog
                .iter()
                .any(|setting| setting.requires_step_up() || setting.guard().is_some());
        let values =
            if watched { self.locked_values(&transaction, tenant).await? } else { Vec::new() };
        for setting in self.catalog.iter().filter(|setting| setting.requires_step_up()) {
            if self.inherited_changes(&transaction, tenant, &values, moved, setting.key()).await? {
                principal.require_fresh(&UNITS_WRITE)?;
                break;
            }
        }
        // Dời nhánh làm đổi giá trị kế thừa của cài đặt module canh bằng permission riêng (vd ngưỡng chênh lệch tiền két):
        // người dời cũng phải có permission đó ở nhánh dời đi và ở nút cha mới — như tự đặt giá trị ở đó. Chỉ khi giá
        // trị thật sự đổi: nút tự đặt giá trị (cả nhánh theo nút) hay hai nút cha cùng giá trị thì dời không đổi gì.
        for setting in self.catalog.iter() {
            let Some(guard) = setting.guard() else { continue };
            if self.inherited_changes(&transaction, tenant, &values, moved, setting.key()).await? {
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
        // Luật chéo của cài đặt theo nút, xét trên cây đã dời (cùng transaction): như lưu thẳng giá trị.
        self.check_moved(&transaction, tenant, &values, id).await?;
        let after = transaction
            .update::<UnitRow>()
            .set(UnitRow::PARENT_ID, Some(parent_id))
            .set(UnitRow::UPDATED_AT, Timestamp::now())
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
}

/// Tìm toàn văn trong danh sách nút: theo từ / đầu từ của tên và mã, xếp theo mức khớp, trang keyset.
pub(crate) const UNIT_SEARCH: TextSearch<UnitRow> =
    TextSearch::new(UnitRow::SEARCH_TEXT, UnitRow::ID);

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
    OrgTarget::unowned(OrgId::from_uuid(id))
}

// `H: Queries`: handle đọc hay transaction ghi của khách — handle tự lọc theo khách.
async fn find<H: Queries>(handle: &H, id: Uuid) -> Result<UnitRow, Error>
where
    autoxide_kernel::db::Tenant: autoxide_kernel::db::AcceptedBy<H::Access>,
{
    handle.find::<UnitRow>().filter(UnitRow::ID.eq(id)).one().await?.ok_or_else(|| not_found(id))
}

/// Nút `id` như `handle` thấy; ngoài phạm vi đọc thì báo như không có.
pub(crate) async fn visible<H: Queries + Executor>(
    handle: &H,
    principal: &Principal,
    id: Uuid,
) -> Result<UnitRow, Error>
where
    autoxide_kernel::db::Tenant: autoxide_kernel::db::AcceptedBy<H::Access>,
{
    let row = find(handle, id).await?;
    hidden(principal.require_at(handle, &UNITS_READ, at(id)).await, id)?;
    Ok(row)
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

/// Nút `id` có lộ với người gọi không: đọc được hay ghi được (quyền ghi không kèm quyền đọc vẫn sửa được nút của mình) thì
/// được; không thì lỗi kiểm ghi, `org_out_of_scope` đổi thành 404 như nút không tồn tại.
async fn seen_or_hidden(
    principal: &Principal,
    transaction: &autoxide_kernel::db::TenantTx,
    id: Uuid,
) -> Result<(), Error> {
    if principal.require_at(transaction, &UNITS_READ, at(id)).await.is_ok() {
        return Ok(());
    }
    hidden(principal.require_at(transaction, &UNITS_WRITE, at(id)).await, id)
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

/// Tên, mã và loại đã kiểm: `None` là không đổi; mã `Some(None)` là xoá.
struct CheckedUnit {
    name: Option<String>,
    code: Option<Option<String>>,
    unit_type: Option<String>,
    /// JSON của địa chỉ đã kiểm; `Some(None)`: bỏ địa chỉ; `None`: không đổi.
    address: Option<Option<String>>,
}

/// Kiểm tên (1–200 ký tự), mã (1–64 ký tự, hay `None` để xoá) và loại (không phải loại của gốc); trường `None` bỏ qua.
/// `address` (đã kiểm ở `check_address`) và `problems` (lỗi địa chỉ) đi cùng để mọi lỗi báo một lần. Trả giá trị đã bỏ
/// khoảng trắng hai đầu.
fn check_unit(
    name: Option<&str>,
    code: Option<Option<&str>>,
    unit_type: Option<&str>,
    address: Option<Option<String>>,
    mut problems: Vec<FieldError>,
) -> Result<CheckedUnit, Error> {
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
    let unit_type = unit_type.map(str::trim);
    if unit_type == Some(ROOT_TYPE) {
        problems.push(root_type_reserved());
    } else if unit_type == Some("") {
        problems.push(FieldError::new("unit_type", "required", "must not be empty"));
    }
    if !problems.is_empty() {
        return Err(Error::validation(problems));
    }
    Ok(CheckedUnit {
        name: name.map(str::to_owned),
        code: code.map(|code| code.map(str::to_owned)),
        unit_type: unit_type.map(str::to_owned),
        address,
    })
}

fn root_type_reserved() -> FieldError {
    FieldError::new(
        "unit_type",
        "reserved",
        "`tenant` is the type of the root unit only; choose another type",
    )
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
        address: address::stored(row.address.as_deref()),
    }
}
