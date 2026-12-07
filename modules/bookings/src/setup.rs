//! Cấu hình đặt lịch của cửa hàng: dịch vụ (thời lượng, đệm, sức chứa, cọc), nhân viên / phòng /
//! thiết bị, lịch làm việc lặp theo thứ (giờ địa phương của nút) và ngoại lệ (nghỉ, ca thêm, UTC).
//! Cần `bookings.services.manage` ở nút của bản ghi.

use autoxide_kernel::time::{Duration, Timestamp};
use std::collections::{BTreeMap, HashSet};

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Col, Handle, InTenant, Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::Actor;
use autoxide_kernel::money::Money;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::{OrgId, TenantContext};

use uuid::Uuid;

use crate::entity::{exception, resource, schedule, service, service_resource};
use crate::events;
use crate::permissions::SERVICES_MANAGE;
use crate::service::{
    BookingsService, at, check_minutes, check_text, default_org, finish, hidden, now,
};
use autoxide_kernel::event::Change;

pub(crate) const PERFORMER: &str = "performer";
pub(crate) const REQUIRED: &str = "required";

/// Cách tính tiền cọc.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Deposit {
    None,
    /// Phần trăm giá (1–100).
    Percent(i64),
    /// Số tiền cố định (đơn vị nhỏ nhất, cùng tiền tệ với giá).
    Amount(i64),
}

impl Deposit {
    pub(crate) fn kind(self) -> &'static str {
        match self {
            Deposit::None => "none",
            Deposit::Percent(_) => "percent",
            Deposit::Amount(_) => "amount",
        }
    }

    pub(crate) fn value(self) -> i64 {
        match self {
            Deposit::None => 0,
            Deposit::Percent(value) | Deposit::Amount(value) => value,
        }
    }

    pub(crate) fn from_columns(kind: &str, value: i64) -> Self {
        match kind {
            "percent" => Deposit::Percent(value),
            "amount" => Deposit::Amount(value),
            _ => Deposit::None,
        }
    }

    /// Tiền cọc cho giá `price` (phần trăm làm tròn xuống tới đơn vị nhỏ nhất).
    pub(crate) fn of(self, price: i64) -> i64 {
        match self {
            Deposit::None => 0,
            Deposit::Percent(percent) => price.saturating_mul(percent) / 100,
            Deposit::Amount(amount) => amount.min(price),
        }
    }
}

/// Dịch vụ cùng nhân viên làm được và tài nguyên cần.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ServiceView {
    pub row: service::Model,
    pub performers: Vec<Uuid>,
    pub required: Vec<Uuid>,
}

impl ServiceView {
    pub(crate) fn deposit(&self) -> Deposit {
        Deposit::from_columns(&self.row.deposit_kind, self.row.deposit_value)
    }

    pub(crate) fn names(&self) -> BTreeMap<String, String> {
        serde_json::from_str(&self.row.names).unwrap_or_default()
    }

    pub(crate) fn price(&self) -> Result<Money, Error> {
        Money::from_columns(self.row.price_minor, &self.row.currency)
    }
}

/// Dữ liệu để tạo dịch vụ.
#[derive(Debug, Clone)]
pub(crate) struct NewService {
    pub org_id: Option<Uuid>,
    pub name: String,
    pub names: BTreeMap<String, String>,
    pub description: String,
    pub duration_minutes: i32,
    pub buffer_before_minutes: i32,
    pub buffer_after_minutes: i32,
    pub price: Money,
    pub deposit: Deposit,
    pub capacity: i32,
    pub performers: Vec<Uuid>,
    pub required: Vec<Uuid>,
}

/// Thay đổi cho dịch vụ; trường `None` giữ nguyên.
#[derive(Debug, Clone, Default)]
pub(crate) struct ServiceChanges {
    pub name: Option<String>,
    pub names: Option<BTreeMap<String, String>>,
    pub description: Option<String>,
    pub duration_minutes: Option<i32>,
    pub buffer_before_minutes: Option<i32>,
    pub buffer_after_minutes: Option<i32>,
    pub price: Option<Money>,
    pub deposit: Option<Deposit>,
    pub capacity: Option<i32>,
    pub active: Option<bool>,
    pub performers: Option<Vec<Uuid>>,
    pub required: Option<Vec<Uuid>>,
}

/// Dữ liệu để tạo tài nguyên.
#[derive(Debug, Clone)]
pub(crate) struct NewResource {
    pub org_id: Option<Uuid>,
    pub kind: String,
    pub name: String,
    pub user_id: Option<Uuid>,
}

/// Thay đổi cho tài nguyên.
#[derive(Debug, Clone, Default)]
pub(crate) struct ResourceChanges {
    pub name: Option<String>,
    /// `Some(None)`: bỏ gắn tài khoản.
    pub user_id: Option<Option<Uuid>>,
    pub active: Option<bool>,
}

/// Một khung giờ lặp do người dùng gửi.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct WeeklyInput {
    pub weekday: i16,
    pub start_minute: i32,
    pub end_minute: i32,
}

/// Một ngoại lệ mới.
#[derive(Debug, Clone)]
pub(crate) struct NewException {
    pub resource_id: Uuid,
    pub kind: String,
    pub starts_at: Timestamp,
    pub ends_at: Timestamp,
    pub reason: String,
}

pub(crate) const RESOURCE_KINDS: [&str; 3] = ["staff", "room", "equipment"];

pub(crate) fn service_not_found(id: Uuid) -> Error {
    Error::not_found("bookings.service_not_found", "There is no bookable service `{id}`.")
        .with_param("id", id)
}

pub(crate) fn resource_not_found(id: Uuid) -> Error {
    Error::not_found(
        "bookings.resource_not_found",
        "There is no staff member, room or equipment `{id}`.",
    )
    .with_param("id", id)
}

fn exception_not_found(id: Uuid) -> Error {
    Error::not_found("bookings.exception_not_found", "There is no schedule exception `{id}`.")
        .with_param("id", id)
}

fn service_snapshot(view: &ServiceView) -> events::ServiceSnapshot {
    let row = &view.row;
    events::ServiceSnapshot {
        org_id: row.org_id,
        name: row.name.clone(),
        duration_minutes: row.duration_minutes,
        buffer_before_minutes: row.buffer_before_minutes,
        buffer_after_minutes: row.buffer_after_minutes,
        price_minor: row.price_minor,
        currency: row.currency.clone(),
        deposit_kind: row.deposit_kind.clone(),
        deposit_value: row.deposit_value,
        capacity: row.capacity,
        active: row.active,
        performers: view.performers.clone(),
        required: view.required.clone(),
    }
}

fn resource_snapshot(row: &resource::Model) -> events::ResourceSnapshot {
    events::ResourceSnapshot {
        org_id: row.org_id,
        kind: row.kind.clone(),
        name: row.name.clone(),
        user_id: row.user_id,
        active: row.active,
    }
}

/// Kiểm các trường số của dịch vụ, gom vào `problems`.
fn check_service_numbers(
    problems: &mut Vec<FieldError>,
    duration: i32,
    before: i32,
    after: i32,
    capacity: i32,
    price: Money,
    deposit: Deposit,
) {
    check_minutes(problems, "duration_minutes", duration, 5, 1440, 5);
    check_minutes(problems, "buffer_before_minutes", before, 0, 240, 5);
    check_minutes(problems, "buffer_after_minutes", after, 0, 240, 5);
    if !(1..=500).contains(&capacity) {
        problems.push(FieldError::new("capacity", "range", "must be 1 to 500"));
    }
    if price.is_negative() {
        problems.push(FieldError::new("price", "range", "must not be negative"));
    }
    match deposit {
        Deposit::Percent(percent) if !(1..=100).contains(&percent) => {
            problems.push(FieldError::new(
                "deposit.value",
                "range",
                "a percentage must be 1 to 100",
            ));
        }
        Deposit::Amount(amount) if amount <= 0 || amount > price.minor() => {
            problems.push(FieldError::new(
                "deposit.value",
                "range",
                "an amount must be more than 0 and at most the price",
            ));
        }
        _ => {}
    }
}

fn check_names(problems: &mut Vec<FieldError>, names: &BTreeMap<String, String>) {
    if names.len() > 20 {
        problems.push(FieldError::new("names", "length", "must list at most 20 languages"));
    }
    for (locale, name) in names {
        if locale.is_empty() || locale.len() > 35 {
            problems.push(FieldError::new(
                format!("names.{locale}"),
                "invalid",
                "is not a language tag",
            ));
        }
        check_text(problems, &format!("names.{locale}"), name, 1, 200);
    }
}

impl BookingsService {
    // ---- Dịch vụ -----------------------------------------------------------------------------

    /// Liên kết tài nguyên của các dịch vụ `ids`.
    async fn links<H: Handle<Access = InTenant>>(
        connection: &H,
        ids: &[Uuid],
    ) -> Result<Vec<service_resource::Model>, Error> {
        connection
            .find::<service_resource::Model>()
            .filter(service_resource::Model::SERVICE_ID.is_in(ids.iter().copied()))
            .order_asc(service_resource::Model::RESOURCE_ID)
            .all()
            .await
    }

    async fn views<H: Handle<Access = InTenant>>(
        connection: &H,
        rows: Vec<service::Model>,
    ) -> Result<Vec<ServiceView>, Error> {
        let ids: Vec<Uuid> = rows.iter().map(|row| row.id).collect();
        let links = Self::links(connection, &ids).await?;
        Ok(rows
            .into_iter()
            .map(|row| {
                let pick = |role: &str| {
                    links
                        .iter()
                        .filter(|link| link.service_id == row.id && link.role == role)
                        .map(|link| link.resource_id)
                        .collect()
                };
                ServiceView { performers: pick(PERFORMER), required: pick(REQUIRED), row }
            })
            .collect())
    }

    /// Dịch vụ `id` (mọi trạng thái), không kiểm quyền — cho đường công khai và đặt chỗ.
    pub(crate) async fn service_view<H: Handle<Access = InTenant>>(
        connection: &H,
        id: Uuid,
    ) -> Result<ServiceView, Error> {
        let row = connection
            .find::<service::Model>()
            .filter(service::Model::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| service_not_found(id))?;
        Self::views(connection, vec![row]).await?.pop().ok_or_else(|| service_not_found(id))
    }

    /// Kiểm danh sách tài nguyên của dịch vụ: có thật, không trùng, không vừa làm vừa cần, và người gọi quản lý được
    /// nút của từng tài nguyên.
    async fn check_links(
        connection: &TenantTx,
        principal: &Principal,
        performers: &[Uuid],
        required: &[Uuid],
        kept: &HashSet<Uuid>,
        problems: &mut Vec<FieldError>,
    ) -> Result<(), Error> {
        if performers.is_empty() {
            problems.push(FieldError::new(
                "performers",
                "required",
                "list at least one resource that gives the service",
            ));
        }
        if performers.len() + required.len() > 100 {
            problems.push(FieldError::new(
                "performers",
                "length",
                "a service can use at most 100 resources",
            ));
        }
        let mut seen = HashSet::new();
        for (field, ids) in [("performers", performers), ("required", required)] {
            for (index, id) in ids.iter().enumerate() {
                if !seen.insert(*id) {
                    problems.push(FieldError::new(
                        format!("{field}[{index}]"),
                        "duplicate",
                        "is listed twice",
                    ));
                }
            }
        }
        let all: Vec<Uuid> = performers.iter().chain(required).copied().collect();
        let rows = connection
            .find::<resource::Model>()
            .filter(resource::Model::ID.is_in(all.iter().copied()))
            .all()
            .await?;
        // Gắn nhân viên / phòng vào dịch vụ là xếp lịch cho họ: người chỉ quản lý nút A không được lấy tài nguyên của
        // nút B. Tài nguyên ngoài phạm vi báo như không có (như đọc thẳng nó) — không lộ là tồn tại.
        let mut found = HashSet::new();
        for row in rows {
            // Tài nguyên đã gắn sẵn (người có quyền rộng hơn gắn): giữ được khi sửa dịch vụ, chỉ tài nguyên MỚI phải
            // nằm trong phạm vi người gọi.
            if kept.contains(&row.id) {
                found.insert(row.id);
                continue;
            }
            match principal.require_at(connection, &SERVICES_MANAGE, at(row.org_id)).await {
                Ok(()) => {
                    found.insert(row.id);
                }
                Err(error) if error.code() == "org_out_of_scope" => {}
                Err(error) => return Err(error),
            }
        }
        for (field, ids) in [("performers", performers), ("required", required)] {
            for (index, id) in ids.iter().enumerate() {
                if !found.contains(id) {
                    problems.push(FieldError::new(
                        format!("{field}[{index}]"),
                        "not_found",
                        "no such resource",
                    ));
                }
            }
        }
        Ok(())
    }

    async fn save_links(
        connection: &TenantTx,
        tenant: &TenantContext,
        service_id: Uuid,
        performers: &[Uuid],
        required: &[Uuid],
    ) -> Result<(), Error> {
        connection
            .delete::<service_resource::Model>()
            .filter(service_resource::Model::SERVICE_ID.eq(service_id))
            .exec()
            .await?;
        let rows: Vec<service_resource::Model> = performers
            .iter()
            .map(|id| (id, PERFORMER))
            .chain(required.iter().map(|id| (id, REQUIRED)))
            .map(|(id, role)| service_resource::Model {
                id: Uuid::now_v7(),
                tenant_id: TenantKey::new(tenant.id()),
                service_id,
                resource_id: *id,
                role: role.to_owned(),
            })
            .collect();
        if !rows.is_empty() {
            connection.insert_many(rows).exec().await?;
        }
        Ok(())
    }

    pub(crate) async fn create_service(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        input: NewService,
    ) -> Result<ServiceView, Error> {
        principal.require(&SERVICES_MANAGE)?;
        let mut problems = Vec::new();
        check_text(&mut problems, "name", &input.name, 1, 200);
        check_names(&mut problems, &input.names);
        check_text(&mut problems, "description", &input.description, 0, 2000);
        check_service_numbers(
            &mut problems,
            input.duration_minutes,
            input.buffer_before_minutes,
            input.buffer_after_minutes,
            input.capacity,
            input.price,
            input.deposit,
        );
        let org = match input.org_id {
            Some(org) => OrgId::from_uuid(org),
            None => default_org(tenant, principal, &SERVICES_MANAGE)?,
        };
        let transaction = tenant.db().begin_write().await?;
        principal.require_write_at(&transaction, &SERVICES_MANAGE, at(org.as_uuid())).await?;
        Self::check_links(
            &transaction,
            principal,
            &input.performers,
            &input.required,
            &HashSet::new(),
            &mut problems,
        )
        .await?;
        finish(problems)?;
        let at_now = now();
        let row = service::Model {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            org_id: org.as_uuid(),
            name: input.name.trim().to_owned(),
            names: serde_json::to_string(&input.names).map_err(Error::internal)?,
            description: input.description.trim().to_owned(),
            duration_minutes: input.duration_minutes,
            buffer_before_minutes: input.buffer_before_minutes,
            buffer_after_minutes: input.buffer_after_minutes,
            price_minor: input.price.minor(),
            currency: input.price.currency().code().to_owned(),
            deposit_kind: input.deposit.kind().to_owned(),
            deposit_value: input.deposit.value(),
            capacity: input.capacity,
            active: true,
            created_at: at_now,
            updated_at: at_now,
        };
        transaction.insert(row.clone()).exec().await?;
        Self::save_links(&transaction, tenant, row.id, &input.performers, &input.required).await?;
        let view = ServiceView { row, performers: input.performers, required: input.required };
        let event = events::ServiceCreated(Change::created(service_snapshot(&view)));
        self.outbox
            .record(
                &transaction,
                tenant,
                Actor::from(principal),
                events::service_subject(view.row.id),
                &event,
            )
            .await?;
        transaction.commit().await?;
        Ok(view)
    }

    pub(crate) async fn update_service(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        changes: ServiceChanges,
    ) -> Result<ServiceView, Error> {
        principal.require(&SERVICES_MANAGE)?;
        let transaction = tenant.db().begin_write().await?;
        let before = Self::service_view(&transaction, id).await?;
        hidden(
            principal.require_at(&transaction, &SERVICES_MANAGE, at(before.row.org_id)).await,
            || service_not_found(id),
        )?;
        principal.require_write_at(&transaction, &SERVICES_MANAGE, at(before.row.org_id)).await?;
        let row = &before.row;
        let price = changes.price.map_or_else(|| before.price(), Ok)?;
        let deposit = changes.deposit.unwrap_or_else(|| before.deposit());
        let mut problems = Vec::new();
        if let Some(name) = &changes.name {
            check_text(&mut problems, "name", name, 1, 200);
        }
        if let Some(names) = &changes.names {
            check_names(&mut problems, names);
        }
        if let Some(description) = &changes.description {
            check_text(&mut problems, "description", description, 0, 2000);
        }
        if changes.price.is_some() && price.currency().code() != row.currency {
            // Đổi tiền tệ là dịch vụ khác: lịch đã đặt giữ giá cũ, không đổi chéo được.
            problems.push(
                FieldError::new("price.currency", "invalid", "must stay {currency}")
                    .with_param("currency", &row.currency),
            );
        }
        check_service_numbers(
            &mut problems,
            changes.duration_minutes.unwrap_or(row.duration_minutes),
            changes.buffer_before_minutes.unwrap_or(row.buffer_before_minutes),
            changes.buffer_after_minutes.unwrap_or(row.buffer_after_minutes),
            changes.capacity.unwrap_or(row.capacity),
            price,
            deposit,
        );
        let performers = changes.performers.clone().unwrap_or_else(|| before.performers.clone());
        let required = changes.required.clone().unwrap_or_else(|| before.required.clone());
        if changes.performers.is_some() || changes.required.is_some() {
            let kept: HashSet<Uuid> =
                before.performers.iter().chain(&before.required).copied().collect();
            Self::check_links(
                &transaction,
                principal,
                &performers,
                &required,
                &kept,
                &mut problems,
            )
            .await?;
        }
        finish(problems)?;
        // Chỉ ghi cột được đổi (như `ActiveModel` trước đây).
        let mut update = transaction.update::<service::Model>().filter(service::Model::ID.eq(id));
        if let Some(name) = changes.name {
            update = update.set(service::Model::NAME, name.trim().to_owned());
        }
        if let Some(names) = changes.names {
            update = update.set(
                service::Model::NAMES,
                serde_json::to_string(&names).map_err(Error::internal)?,
            );
        }
        if let Some(description) = changes.description {
            update = update.set(service::Model::DESCRIPTION, description.trim().to_owned());
        }
        if let Some(value) = changes.duration_minutes {
            update = update.set(service::Model::DURATION_MINUTES, value);
        }
        if let Some(value) = changes.buffer_before_minutes {
            update = update.set(service::Model::BUFFER_BEFORE_MINUTES, value);
        }
        if let Some(value) = changes.buffer_after_minutes {
            update = update.set(service::Model::BUFFER_AFTER_MINUTES, value);
        }
        if let Some(value) = changes.capacity {
            update = update.set(service::Model::CAPACITY, value);
        }
        if let Some(value) = changes.active {
            update = update.set(service::Model::ACTIVE, value);
        }
        let saved = update
            .set(service::Model::PRICE_MINOR, price.minor())
            .set(service::Model::DEPOSIT_KIND, deposit.kind().to_owned())
            .set(service::Model::DEPOSIT_VALUE, deposit.value())
            .set(service::Model::UPDATED_AT, now())
            .returning()
            .await?
            .into_iter()
            .next()
            .ok_or_else(|| service_not_found(id))?;
        if changes.performers.is_some() || changes.required.is_some() {
            Self::save_links(&transaction, tenant, id, &performers, &required).await?;
        }
        let after = ServiceView { row: saved, performers, required };
        let event = events::ServiceUpdated(Change::updated(
            service_snapshot(&before),
            service_snapshot(&after),
        ));
        self.outbox
            .record(
                &transaction,
                tenant,
                Actor::from(principal),
                events::service_subject(id),
                &event,
            )
            .await?;
        transaction.commit().await?;
        Ok(after)
    }

    pub(crate) async fn get_service(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<ServiceView, Error> {
        principal.require(&SERVICES_MANAGE)?;
        let read = tenant.db().read();
        let view = Self::service_view(&read, id).await?;
        hidden(principal.require_at(&read, &SERVICES_MANAGE, at(view.row.org_id)).await, || {
            service_not_found(id)
        })?;
        Ok(view)
    }

    pub(crate) async fn list_services(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        page: &PageRequest,
    ) -> Result<Page<ServiceView>, Error> {
        let scope = principal.scope(
            &SERVICES_MANAGE,
            service::Model::ORG_ID,
            None::<Col<service::Model, Uuid>>,
        )?;
        let read = tenant.db().read();
        let page =
            read.find::<service::Model>().filter(scope).page(service::Model::ID, page).await?;
        let views = Self::views(&read, page.data).await?;
        Ok(autoxide_kernel::pagination::Page { data: views, pagination: page.pagination })
    }

    /// Dịch vụ đang nhận đặt (công khai), tuỳ chọn chỉ của nút `org`, sắp theo tên.
    pub(crate) async fn public_services(
        &self,
        tenant: &TenantContext,
        org: Option<Uuid>,
        page: &PageRequest,
    ) -> Result<Page<ServiceView>, Error> {
        let read = tenant.db().read();
        let mut select = read.find::<service::Model>().filter(service::Model::ACTIVE.eq(true));
        if let Some(org) = org {
            select = select.filter(service::Model::ORG_ID.eq(org));
        }
        // Theo tên rồi id, keyset trong database (index `bookings_services_public_page_idx` /
        // `bookings_services_public_org_page_idx`, m0009).
        let rows = select
            .page_by(service::Model::NAME, |row| row.name.clone(), service::Model::ID, page)
            .await?;
        let data = Self::views(&read, rows.data).await?;
        Ok(Page { data, pagination: rows.pagination })
    }

    // ---- Tài nguyên --------------------------------------------------------------------------

    pub(crate) async fn resource_row<H: Handle<Access = InTenant>>(
        connection: &H,
        id: Uuid,
    ) -> Result<resource::Model, Error> {
        connection
            .find::<resource::Model>()
            .filter(resource::Model::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| resource_not_found(id))
    }

    pub(crate) async fn create_resource(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        input: NewResource,
    ) -> Result<resource::Model, Error> {
        principal.require(&SERVICES_MANAGE)?;
        let mut problems = Vec::new();
        check_text(&mut problems, "name", &input.name, 1, 200);
        if !RESOURCE_KINDS.contains(&input.kind.as_str()) {
            problems.push(FieldError::new(
                "kind",
                "invalid",
                "must be `staff`, `room` or `equipment`",
            ));
        }
        if input.user_id.is_some() && input.kind != "staff" {
            problems.push(FieldError::new(
                "user_id",
                "invalid",
                "only staff can be linked to an account",
            ));
        }
        finish(problems)?;
        let org = match input.org_id {
            Some(org) => OrgId::from_uuid(org),
            None => default_org(tenant, principal, &SERVICES_MANAGE)?,
        };
        let transaction = tenant.db().begin_write().await?;
        principal.require_write_at(&transaction, &SERVICES_MANAGE, at(org.as_uuid())).await?;
        let at_now = now();
        let row = resource::Model {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            org_id: org.as_uuid(),
            kind: input.kind,
            name: input.name.trim().to_owned(),
            user_id: input.user_id,
            active: true,
            created_at: at_now,
            updated_at: at_now,
        };
        transaction.insert(row.clone()).exec().await?;
        let event = events::ResourceCreated(Change::created(resource_snapshot(&row)));
        self.outbox
            .record(
                &transaction,
                tenant,
                Actor::from(principal),
                events::resource_subject(row.id),
                &event,
            )
            .await?;
        transaction.commit().await?;
        Ok(row)
    }

    pub(crate) async fn update_resource(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        changes: ResourceChanges,
    ) -> Result<resource::Model, Error> {
        principal.require(&SERVICES_MANAGE)?;
        let mut problems = Vec::new();
        if let Some(name) = &changes.name {
            check_text(&mut problems, "name", name, 1, 200);
        }
        let transaction = tenant.db().begin_write().await?;
        let before = Self::resource_row(&transaction, id).await?;
        hidden(
            principal.require_at(&transaction, &SERVICES_MANAGE, at(before.org_id)).await,
            || resource_not_found(id),
        )?;
        principal.require_write_at(&transaction, &SERVICES_MANAGE, at(before.org_id)).await?;
        if matches!(changes.user_id, Some(Some(_))) && before.kind != "staff" {
            problems.push(FieldError::new(
                "user_id",
                "invalid",
                "only staff can be linked to an account",
            ));
        }
        finish(problems)?;
        // Chỉ ghi cột được đổi (như `ActiveModel` trước đây).
        let mut update = transaction.update::<resource::Model>().filter(resource::Model::ID.eq(id));
        if let Some(name) = changes.name {
            update = update.set(resource::Model::NAME, name.trim().to_owned());
        }
        if let Some(user) = changes.user_id {
            update = update.set(resource::Model::USER_ID, user);
        }
        if let Some(value) = changes.active {
            update = update.set(resource::Model::ACTIVE, value);
        }
        let after = update
            .set(resource::Model::UPDATED_AT, now())
            .returning()
            .await?
            .into_iter()
            .next()
            .ok_or_else(|| resource_not_found(id))?;
        let event = events::ResourceUpdated(Change::updated(
            resource_snapshot(&before),
            resource_snapshot(&after),
        ));
        self.outbox
            .record(
                &transaction,
                tenant,
                Actor::from(principal),
                events::resource_subject(id),
                &event,
            )
            .await?;
        transaction.commit().await?;
        Ok(after)
    }

    pub(crate) async fn get_resource(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<resource::Model, Error> {
        principal.require(&SERVICES_MANAGE)?;
        let read = tenant.db().read();
        let row = Self::resource_row(&read, id).await?;
        hidden(principal.require_at(&read, &SERVICES_MANAGE, at(row.org_id)).await, || {
            resource_not_found(id)
        })?;
        Ok(row)
    }

    pub(crate) async fn list_resources(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        page: &PageRequest,
    ) -> Result<Page<resource::Model>, Error> {
        let scope = principal.scope(
            &SERVICES_MANAGE,
            resource::Model::ORG_ID,
            None::<Col<resource::Model, Uuid>>,
        )?;
        tenant
            .db()
            .read()
            .find::<resource::Model>()
            .filter(scope)
            .page(resource::Model::ID, page)
            .await
    }

    // ---- Lịch làm việc ------------------------------------------------------------------------

    pub(crate) async fn schedule(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        resource_id: Uuid,
    ) -> Result<Vec<schedule::Model>, Error> {
        self.get_resource(tenant, principal, resource_id).await?;
        Self::schedule_rows(&tenant.db().read(), &[resource_id]).await
    }

    pub(crate) async fn schedule_rows<H: Handle<Access = InTenant>>(
        connection: &H,
        resources: &[Uuid],
    ) -> Result<Vec<schedule::Model>, Error> {
        connection
            .find::<schedule::Model>()
            .filter(schedule::Model::RESOURCE_ID.is_in(resources.iter().copied()))
            .order_asc(schedule::Model::WEEKDAY)
            .order_asc(schedule::Model::START_MINUTE)
            .all()
            .await
    }

    /// Thay cả lịch tuần của tài nguyên. Khung trong cùng một ngày không chồng nhau.
    pub(crate) async fn replace_schedule(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        resource_id: Uuid,
        ranges: Vec<WeeklyInput>,
    ) -> Result<Vec<schedule::Model>, Error> {
        principal.require(&SERVICES_MANAGE)?;
        let mut problems = Vec::new();
        if ranges.len() > 70 {
            problems.push(FieldError::new("ranges", "length", "must list at most 70 ranges"));
        }
        for (index, range) in ranges.iter().enumerate() {
            if !(1..=7).contains(&range.weekday) {
                problems.push(FieldError::new(
                    format!("ranges[{index}].weekday"),
                    "range",
                    "must be 1 (Monday) to 7 (Sunday)",
                ));
            }
            if range.start_minute < 0 || range.start_minute % 5 != 0 || range.start_minute >= 1440 {
                problems.push(FieldError::new(
                    format!("ranges[{index}].start_minute"),
                    "range",
                    "must be 0 to 1435, in steps of 5",
                ));
            }
            if range.end_minute <= range.start_minute
                || range.end_minute > 1440
                || range.end_minute % 5 != 0
            {
                problems.push(FieldError::new(
                    format!("ranges[{index}].end_minute"),
                    "range",
                    "must be after `start_minute`, at most 1440, in steps of 5",
                ));
            }
        }
        let mut sorted = ranges.clone();
        sorted.sort_by_key(|range| (range.weekday, range.start_minute));
        if sorted.windows(2).any(|pair| {
            pair[0].weekday == pair[1].weekday && pair[1].start_minute < pair[0].end_minute
        }) {
            problems.push(FieldError::new(
                "ranges",
                "overlap",
                "ranges of the same day must not overlap",
            ));
        }
        finish(problems)?;
        let transaction = tenant.db().begin_write().await?;
        let row = Self::resource_row(&transaction, resource_id).await?;
        hidden(principal.require_at(&transaction, &SERVICES_MANAGE, at(row.org_id)).await, || {
            resource_not_found(resource_id)
        })?;
        principal.require_write_at(&transaction, &SERVICES_MANAGE, at(row.org_id)).await?;
        let before = Self::schedule_rows(&transaction, &[resource_id]).await?;
        transaction
            .delete::<schedule::Model>()
            .filter(schedule::Model::RESOURCE_ID.eq(resource_id))
            .exec()
            .await?;
        let rows: Vec<schedule::Model> = sorted
            .iter()
            .map(|range| schedule::Model {
                id: Uuid::now_v7(),
                tenant_id: TenantKey::new(tenant.id()),
                resource_id,
                weekday: range.weekday,
                start_minute: range.start_minute,
                end_minute: range.end_minute,
            })
            .collect();
        if !rows.is_empty() {
            transaction.insert_many(rows).exec().await?;
        }
        let after = Self::schedule_rows(&transaction, &[resource_id]).await?;
        let org_id = row.org_id;
        let snapshot = |rows: &[schedule::Model]| events::ScheduleSnapshot {
            org_id,
            ranges: rows
                .iter()
                .map(|row| (row.weekday, row.start_minute, row.end_minute))
                .collect(),
        };
        let event = events::ScheduleReplaced(Change::updated(snapshot(&before), snapshot(&after)));
        self.outbox
            .record(
                &transaction,
                tenant,
                Actor::from(principal),
                events::resource_subject(resource_id),
                &event,
            )
            .await?;
        transaction.commit().await?;
        Ok(after)
    }

    // ---- Ngoại lệ ----------------------------------------------------------------------------

    pub(crate) async fn create_exception(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        input: NewException,
    ) -> Result<exception::Model, Error> {
        principal.require(&SERVICES_MANAGE)?;
        let mut problems = Vec::new();
        if !["closed", "open"].contains(&input.kind.as_str()) {
            problems.push(FieldError::new(
                "kind",
                "invalid",
                "must be `closed` (time off) or `open` (extra hours)",
            ));
        }
        if input.ends_at <= input.starts_at {
            problems.push(FieldError::new("ends_at", "range", "must be after `starts_at`"));
        } else if input.ends_at.since(input.starts_at) > Duration::from_hours(24 * 366) {
            problems.push(FieldError::new(
                "ends_at",
                "range",
                "an exception lasts at most 366 days",
            ));
        }
        check_text(&mut problems, "reason", &input.reason, 0, 200);
        finish(problems)?;
        let transaction = tenant.db().begin_write().await?;
        let resource = Self::resource_row(&transaction, input.resource_id).await?;
        hidden(
            principal.require_at(&transaction, &SERVICES_MANAGE, at(resource.org_id)).await,
            || resource_not_found(input.resource_id),
        )?;
        principal.require_write_at(&transaction, &SERVICES_MANAGE, at(resource.org_id)).await?;
        let row = exception::Model {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            resource_id: input.resource_id,
            kind: input.kind,
            starts_at: input.starts_at,
            ends_at: input.ends_at,
            reason: input.reason.trim().to_owned(),
            created_at: now(),
        };
        transaction.insert(row.clone()).exec().await?;
        let event =
            events::ExceptionCreated(Change::created(exception_snapshot(&row, resource.org_id)));
        self.outbox
            .record(
                &transaction,
                tenant,
                Actor::from(principal),
                events::resource_subject(row.resource_id),
                &event,
            )
            .await?;
        transaction.commit().await?;
        Ok(row)
    }

    pub(crate) async fn delete_exception(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<(), Error> {
        principal.require(&SERVICES_MANAGE)?;
        let transaction = tenant.db().begin_write().await?;
        let row = transaction
            .find::<exception::Model>()
            .filter(exception::Model::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| exception_not_found(id))?;
        let resource = Self::resource_row(&transaction, row.resource_id).await?;
        hidden(
            principal.require_at(&transaction, &SERVICES_MANAGE, at(resource.org_id)).await,
            || exception_not_found(id),
        )?;
        principal.require_write_at(&transaction, &SERVICES_MANAGE, at(resource.org_id)).await?;
        let deleted = transaction
            .delete::<exception::Model>()
            .filter(exception::Model::ID.eq(id))
            .exec()
            .await?;
        if deleted == 0 {
            transaction.rollback().await?;
            return Err(exception_not_found(id));
        }
        let event =
            events::ExceptionDeleted(Change::deleted(exception_snapshot(&row, resource.org_id)));
        self.outbox
            .record(
                &transaction,
                tenant,
                Actor::from(principal),
                events::resource_subject(row.resource_id),
                &event,
            )
            .await?;
        transaction.commit().await?;
        Ok(())
    }

    /// Ngoại lệ của tài nguyên chạm khoảng [from, to).
    pub(crate) async fn exceptions(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        resource_id: Uuid,
        from: Timestamp,
        to: Timestamp,
        page: &PageRequest,
    ) -> Result<Page<exception::Model>, Error> {
        self.get_resource(tenant, principal, resource_id).await?;
        // Một trang theo giờ bắt đầu rồi id, keyset trong database (index `bookings_exceptions_page_idx`).
        tenant
            .db()
            .read()
            .find::<exception::Model>()
            .filter(exception::Model::RESOURCE_ID.eq(resource_id))
            .filter(exception::Model::STARTS_AT.lt(to))
            .filter(exception::Model::ENDS_AT.gt(from))
            .page_by(exception::Model::STARTS_AT, |row| row.starts_at, exception::Model::ID, page)
            .await
    }

    pub(crate) async fn exception_rows<H: Handle<Access = InTenant>>(
        connection: &H,
        resources: &[Uuid],
        from: Timestamp,
        to: Timestamp,
    ) -> Result<Vec<exception::Model>, Error> {
        connection
            .find::<exception::Model>()
            .filter(exception::Model::RESOURCE_ID.is_in(resources.iter().copied()))
            .filter(exception::Model::STARTS_AT.lt(to))
            .filter(exception::Model::ENDS_AT.gt(from))
            .order_asc(exception::Model::STARTS_AT)
            .limit(2000)
            .all()
            .await
    }
}

fn exception_snapshot(row: &exception::Model, org_id: Uuid) -> events::ExceptionSnapshot {
    events::ExceptionSnapshot {
        id: row.id,
        org_id,
        kind: row.kind.clone(),
        starts_at: row.starts_at,
        ends_at: row.ends_at,
        reason: row.reason.clone(),
    }
}
