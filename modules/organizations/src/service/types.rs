//! Loại nút của khách (danh sách, tạo, sửa, xoá): phần của `OrgService`, tách khỏi `service.rs` cho file ngắn.
//! Module con của `service` nên dùng được hàm và trường riêng tư của nó.

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Queries, TenantKey, TenantTx, is_unique_violation};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Actor, Change};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::{OrgTree, TenantContext};
use autoxide_kernel::time::Timestamp;

use super::{
    NewUnitType, OrgService, ROOT_TYPE, UnitRow, UnitTypeRow, find_type, length, too_long,
    type_not_found,
};
use crate::entity::UnitType;
use crate::events::{self, UnitTypeSnapshot};
use crate::permissions::{TYPES_MANAGE, UNITS_READ};
use autoxide_kernel::unstable::version;

const TYPE_NAME_MAX: usize = 100;
const DESCRIPTION_MAX: usize = 1000;

impl OrgService {
    /// Loại nút của khách theo mã, keyset trong database. Bảng không có cột ID riêng: khoá chính
    /// (`tenant_id`, `code`) và mọi câu lọc một khách, nên mã đã duy nhất trong câu — cột phụ phá hoà
    /// của keyset là `tenant_id` (bằng nhau trên mọi dòng, không bao giờ quyết thứ tự; cursor chỉ mang
    /// ID của chính khách gọi). Index: khoá chính (`tenant_id`, `code`).
    /// Cần `organizations.units.read` ở bất kỳ độ sâu nào.
    pub(crate) async fn list_types(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        page: &PageRequest,
    ) -> Result<Page<UnitTypeRow>, Error> {
        principal.may_attempt(&UNITS_READ)?;
        self.ensure_root_cached(tenant).await?;
        tenant
            .db()
            .read()
            .find::<UnitType>()
            .page_by_keyed(
                UnitType::CODE,
                |row| row.code.clone(),
                UnitType::TENANT_ID,
                |row| row.tenant_id.as_uuid(),
                page,
            )
            .await
    }

    /// Loại nút `code` của khách. Cần `organizations.units.read` ở bất kỳ độ sâu nào.
    pub(crate) async fn get_type(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        code: &str,
    ) -> Result<UnitTypeRow, Error> {
        principal.may_attempt(&UNITS_READ)?;
        self.ensure_root_cached(tenant).await?;
        find_type(&tenant.db().read(), code).await
    }

    pub(crate) async fn create_type(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        input: NewUnitType,
    ) -> Result<UnitTypeRow, Error> {
        principal.require(&TYPES_MANAGE)?;
        let code = input.code.trim().to_owned();
        let (name, description) =
            check_type(Some(&code), Some(&input.name), Some(&input.description))?;
        self.ensure_root_cached(tenant).await?;
        let now = Timestamp::now();
        let transaction = tenant.db().begin_write().await?;
        let row = UnitType {
            tenant_id: TenantKey::new(tenant.id()),
            code: code.clone(),
            name: name.unwrap_or_default(),
            description: description.unwrap_or_default(),
            created_at: now,
            updated_at: now,
        };
        transaction
            .insert(row.clone())
            .exec()
            .await
            .map_err(|error| if is_unique_violation(&error) { type_taken(&code) } else { error })?;
        let change = Change::created(type_snapshot(&row));
        self.outbox
            .record(
                &transaction,
                tenant,
                Actor::from(principal),
                events::type_subject(&code),
                &events::UnitTypeChanged(change),
            )
            .await?;
        transaction.commit().await?;
        Ok(row)
    }

    /// Đổi tên / mô tả. `expected`: `updated_at` người gọi đã đọc (`If-Match`).
    pub(crate) async fn update_type(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        code: &str,
        name: Option<String>,
        description: Option<String>,
        expected: Option<Timestamp>,
    ) -> Result<UnitTypeRow, Error> {
        principal.require(&TYPES_MANAGE)?;
        let (name, description) = check_type(None, name.as_deref(), description.as_deref())?;
        self.ensure_root_cached(tenant).await?;
        let transaction = tenant.db().begin_write().await?;
        let before = lock_type(&transaction, code).await?;
        version::require(before.updated_at, expected)?;
        let mut update = transaction
            .update::<UnitType>()
            .set(UnitType::UPDATED_AT, Timestamp::now())
            .filter(UnitType::CODE.eq(code.to_owned()));
        if let Some(name) = name {
            update = update.set(UnitType::NAME, name);
        }
        if let Some(description) = description {
            update = update.set(UnitType::DESCRIPTION, description);
        }
        let after =
            update.returning().await?.into_iter().next().ok_or_else(|| type_not_found(code))?;
        let change = Change::updated(type_snapshot(&before), type_snapshot(&after));
        self.outbox
            .record(
                &transaction,
                tenant,
                Actor::from(principal),
                events::type_subject(code),
                &events::UnitTypeChanged(change),
            )
            .await?;
        transaction.commit().await?;
        Ok(after)
    }

    /// Xoá loại nút `code`; loại đang dùng → 409 `organizations.unit_type_in_use`. `expected`: như `update_type`.
    pub(crate) async fn delete_type(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        code: &str,
        expected: Option<Timestamp>,
    ) -> Result<(), Error> {
        principal.require(&TYPES_MANAGE)?;
        if code == ROOT_TYPE {
            return Err(Error::conflict(
                "organizations.unit_type_reserved",
                "The unit type `tenant` belongs to the root unit and cannot be deleted.",
            ));
        }
        // Khoá cây như lệnh thêm nút (thêm nút kiểm loại rồi ghi nút trong khi giữ khoá này): đếm nút dùng loại
        // rồi xoá loại trong cùng khoá, nên không có nút nào mang loại vừa xoá. Không khoá thì trên Postgres
        // (READ COMMITTED) lượt đếm không thấy nút đang thêm dở, cả hai cùng commit.
        self.ensure_root_cached(tenant).await?;
        let transaction = tenant.db().begin_write().await?;
        OrgTree::lock(&transaction, tenant.id()).await?;
        let before = lock_type(&transaction, code).await?;
        version::require(before.updated_at, expected)?;
        let used = transaction
            .find::<UnitRow>()
            .filter(UnitRow::UNIT_TYPE.eq(code.to_owned()))
            .count()
            .await?;
        if used > 0 {
            return Err(Error::conflict(
                "organizations.unit_type_in_use",
                "The unit type `{code}` is used by {count} units, so it cannot be deleted; a type that units use stays in place.",
            )
            .with_param("code", code)
            .with_param("count", used));
        }
        transaction.delete::<UnitType>().filter(UnitType::CODE.eq(code.to_owned())).exec().await?;
        let change = Change::deleted(type_snapshot(&before));
        self.outbox
            .record(
                &transaction,
                tenant,
                Actor::from(principal),
                events::type_subject(code),
                &events::UnitTypeChanged(change),
            )
            .await?;
        transaction.commit().await?;
        Ok(())
    }
}

/// Loại nút `code`, dòng đã khoá tới hết transaction (kiểm phiên bản rồi mới ghi hay xoá).
async fn lock_type(transaction: &TenantTx, code: &str) -> Result<UnitTypeRow, Error> {
    transaction
        .find::<UnitType>()
        .filter(UnitType::CODE.eq(code.to_owned()))
        .for_update()
        .one()
        .await?
        .ok_or_else(|| type_not_found(code))
}

fn type_taken(code: &str) -> Error {
    Error::conflict(
        "organizations.unit_type_taken",
        "The unit type `{code}` already exists. Choose another code.",
    )
    .with_param("code", code)
}

/// Mã loại nút: `[a-z][a-z0-9_]{0,31}`.
fn valid_type_code(code: &str) -> bool {
    let mut chars = code.chars();
    chars.next().is_some_and(|first| first.is_ascii_lowercase())
        && code.len() <= 32
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

fn check_type(
    code: Option<&str>,
    name: Option<&str>,
    description: Option<&str>,
) -> Result<(Option<String>, Option<String>), Error> {
    let mut problems = Vec::new();
    if let Some(code) = code {
        if !valid_type_code(code) {
            problems.push(FieldError::new(
                "code",
                "pattern",
                "must start with a lower-case letter, then up to 31 lower-case letters, digits or `_`",
            ));
        } else if code == ROOT_TYPE {
            problems.push(FieldError::new(
                "code",
                "reserved",
                "`tenant` is the type of the root unit",
            ));
        }
    }
    let name = name.map(str::trim);
    if name.is_some_and(|name| !(1..=TYPE_NAME_MAX).contains(&name.chars().count())) {
        problems.push(length("name", TYPE_NAME_MAX));
    }
    let description = description.map(str::trim);
    if description.is_some_and(|text| text.chars().count() > DESCRIPTION_MAX) {
        problems.push(too_long("description", DESCRIPTION_MAX));
    }
    if !problems.is_empty() {
        return Err(Error::validation(problems));
    }
    Ok((name.map(str::to_owned), description.map(str::to_owned)))
}

fn type_snapshot(row: &UnitTypeRow) -> UnitTypeSnapshot {
    UnitTypeSnapshot {
        code: row.code.clone(),
        name: row.name.clone(),
        description: row.description.clone(),
    }
}
