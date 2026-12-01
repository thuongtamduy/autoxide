//! Service của module `plans`: gói, giá, thuê bao, gói thêm, ghi đè, và quyền dùng gộp lại của mỗi
//! khách. Handler REST, tool MCP và bên cung cấp `dyn Entitlements` chỉ gọi vào đây.
//!
//! Mọi bảng ở database điều khiển (`databases.control()`); event ghi dưới khách nền tảng.

use autoxide_kernel::time;
use autoxide_kernel::time::Timestamp;
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use autoxide_kernel::access::Principal;
use autoxide_kernel::entitlement::{EntitlementsHandle, TenantAccess, TenantEntitlements};
use autoxide_kernel::error::{Error, ErrorKind, FieldError};
use autoxide_kernel::event::{Actor, Event, Outbox};
use autoxide_kernel::money::Money;
use autoxide_kernel::pagination::{
    MAX_LIMIT, NaturalOrderPageQuery, Page, PageRequest, SortValue, fetch_page, fetch_page_by,
};
use autoxide_kernel::rows;
use autoxide_kernel::tenancy::{DEFAULT_TENANT, DatabaseRegistry, TenantId};
use sea_orm::{
    ActiveModelTrait, ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, QueryOrder, Set,
    SqlErr,
};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::entity::{
    addon, grant, plan, plan_feature, plan_limit, plan_module, price, settings, subscription,
};
use crate::events;
use crate::merge::{self, Grants, Override, OverrideKind};

mod errors;
mod overrides;
mod subscriptions;
pub(crate) use errors::*;
pub(crate) use subscriptions::*;

/// Giờ hiện tại, cắt ở micro giây (độ chính xác của cột thời gian trên cả hai database).
pub(crate) fn now() -> Timestamp {
    Timestamp::now()
}

/// Dữ liệu để tạo hay thay một gói.
#[derive(Debug, Clone, Default)]
pub(crate) struct PlanInput {
    pub code: String,
    pub name: String,
    pub description: String,
    pub kind: String,
    pub status: String,
    pub is_default: bool,
    pub trial_days: i32,
    pub grace_days: i32,
    pub suspend_days: i32,
    pub retention_days: i32,
    pub renewal_lead_days: i32,
    pub placement: String,
    pub requires_kyc: bool,
    pub sample_data: bool,
    pub self_signup: bool,
    pub modules: Vec<String>,
    pub features: Vec<String>,
    pub limits: BTreeMap<String, Option<i64>>,
}

/// Một gói kèm module, tính năng, hạn mức và giá của nó.
#[derive(Debug, Clone)]
pub(crate) struct PlanRow {
    pub plan: plan::Model,
    pub grants: Grants,
    pub prices: Vec<price::Model>,
    /// Số khách đang dùng gói (chỉ cho nhà vận hành; `None` ở catalog công khai).
    pub subscribers: Option<i64>,
}

/// Một giá mới của gói.
#[derive(Debug, Clone)]
pub(crate) struct PriceInput {
    pub kind: String,
    pub interval: String,
    pub interval_count: i32,
    pub amount: Money,
    pub limit_key: Option<String>,
    pub included: i64,
    pub tax_category: Option<String>,
}

/// Gán gói cho một khách (nhà vận hành).
#[derive(Debug, Clone)]
pub(crate) struct AssignInput {
    pub plan_id: Uuid,
    pub price_id: Option<Uuid>,
    /// Cho dùng thử nếu gói có và khách chưa dùng thử lần nào.
    pub trial: bool,
    /// `None`: giữ gói thêm đang có; `Some`: thay hẳn bằng danh sách này.
    pub addons: Option<Vec<(Uuid, i32)>>,
}

/// Thuê bao kèm gói thêm.
#[derive(Debug, Clone)]
pub(crate) struct SubscriptionRow {
    pub subscription: subscription::Model,
    pub addons: Vec<addon::Model>,
    /// Mã và tên của gói chính (kể cả gói đã ngừng bán).
    pub plan: Option<(String, String)>,
}

/// Một ghi đè mới.
#[derive(Debug, Clone)]
pub(crate) struct OverrideInput {
    pub kind: String,
    pub key: String,
    pub enabled: Option<bool>,
    pub max_value: Option<i64>,
    pub reason: String,
    pub expires_at: Option<Timestamp>,
}

/// Lọc danh sách ghi đè của mọi khách.
#[derive(Debug, Clone, Default)]
pub(crate) struct OverrideFilter {
    pub tenant_id: Option<Uuid>,
    pub kind: Option<String>,
    pub key: Option<String>,
    pub active: Option<bool>,
}

/// Lọc danh sách thuê bao.
#[derive(Debug, Clone, Default)]
pub(crate) struct SubscriptionFilter {
    pub status: Option<String>,
    pub plan_id: Option<Uuid>,
    pub tenant_id: Option<Uuid>,
}

pub(crate) struct PlansService {
    pub databases: DatabaseRegistry,
    pub outbox: Outbox,
    pub entitlements: EntitlementsHandle,
    pub cache: Cache,
    /// Hạn của một chỗ giữ chưa xác nhận.
    pub hold: time::Duration,
    /// Sổ khách của kernel: khoá hẳn khách (`suspend`, xoá sau thời hạn lưu).
    pub tenants: Option<Arc<autoxide_kernel::tenancy::TenantAdmin>>,
    /// Gửi mail nhắc thanh toán (module `mail`); `None` thì không nhắc.
    pub mailer: Option<Arc<dyn autoxide_kernel::mail::Mailer>>,
    pub translations: autoxide_kernel::i18n::Translations,
    /// `AUTOXIDE_PLANS_REMINDER_DAYS`: nhắc trước hạn chừng này ngày.
    pub reminder_days: Vec<u32>,
    /// Xuất dữ liệu khách của kernel: tự xin một lượt khi thuê bao bị huỷ (D-328).
    pub exports: Option<Arc<autoxide_kernel::tenancy::TenantExports>>,
    /// Kiểm địa chỉ của hồ sơ xuất hoá đơn (module `address`); `None` thì không nhận địa chỉ.
    pub units: Option<Arc<dyn autoxide_address::api::AdministrativeUnits>>,
    /// Hàng đợi job của module (cấp phát khách chạy nền).
    pub jobs: autoxide_kernel::job::JobQueue,
    /// Mời quản trị viên của khách mới (module `auth`); `None` thì bước mời báo lỗi.
    pub invitations: Option<Arc<dyn autoxide_auth::api::Invitations>>,
    /// Lập hoá đơn thuê bao (module `invoices`); `None` thì kỳ không có hoá đơn.
    pub invoices: Option<Arc<dyn autoxide_invoices::api::Invoices>>,
    /// Thu tiền thuê bao qua cổng thanh toán (module `ledger`); `None` thì chỉ thu tay.
    pub ledger: Option<Arc<dyn autoxide_ledger::api::Ledger>>,
    /// `AUTOXIDE_PLANS_TAX_CATEGORY`: nhóm thuế của dòng thuê bao trên hoá đơn.
    pub tax_category: String,
    /// Thông báo tới quản trị viên khách (module `notifications`); `None` thì không báo.
    pub notifier: Option<Arc<dyn autoxide_notifications::api::Notifier>>,
    /// Định danh người đăng ký khách mới (module `compliance`); `None` thì gói `requires_kyc` không
    /// mở cho tự đăng ký.
    pub kyc: Option<Arc<dyn autoxide_compliance::api::KycGate>>,
    /// Ghi chấp nhận điều khoản của người đăng ký (module `compliance`); `None` thì bỏ qua.
    pub acceptance: Option<Arc<dyn autoxide_compliance::api::AcceptanceGate>>,
    /// Chống spam cho đăng ký công khai (kernel).
    pub guard: Arc<autoxide_kernel::antispam::SpamGuard>,
    /// `AUTOXIDE_PLANS_SIGNUP*`.
    pub signup: crate::config::SignupConfig,
    /// Kết nối tới cửa hàng ứng dụng (bước 69 P4), module kết nối góp; rỗng: không mua trong app.
    pub stores: Vec<std::sync::Arc<dyn autoxide_kernel::unstable::store::StorePurchases>>,
}

/// Bộ nhớ đệm quyền dùng theo khách trong tiến trình (`AUTOXIDE_PLANS_CACHE_SECONDS`): quyền dùng
/// đổi ở máy chủ khác có hiệu lực ở đây sau tối đa chừng này.
pub(crate) struct Cache {
    ttl: Duration,
    // `Mutex` chuẩn: chỉ giữ trong vài phép tính, không giữ qua `.await`.
    entries: Mutex<HashMap<TenantId, (Instant, Arc<TenantEntitlements>)>>,
}

impl Cache {
    pub(crate) fn new(ttl: Duration) -> Self {
        Cache { ttl, entries: Mutex::default() }
    }

    fn get(&self, tenant: TenantId) -> Option<Arc<TenantEntitlements>> {
        if self.ttl.is_zero() {
            return None;
        }
        let entries = self.entries.lock().ok()?;
        entries
            .get(&tenant)
            .filter(|(at, _)| at.elapsed() < self.ttl)
            .map(|(_, value)| value.clone())
    }

    fn put(&self, tenant: TenantId, value: Arc<TenantEntitlements>) {
        if self.ttl.is_zero() {
            return;
        }
        if let Ok(mut entries) = self.entries.lock() {
            entries.insert(tenant, (Instant::now(), value));
        }
    }

    pub(crate) fn forget(&self, tenant: TenantId) {
        if let Ok(mut entries) = self.entries.lock() {
            entries.remove(&tenant);
        }
    }

    pub(crate) fn clear(&self) {
        if let Ok(mut entries) = self.entries.lock() {
            entries.clear();
        }
    }
}

impl PlansService {
    fn control(&self) -> &autoxide_kernel::database::Database {
        self.databases.control()
    }

    /// Ghi `event` dưới khách nền tảng, trong `connection` (transaction của thay đổi).
    pub(crate) async fn record<C: ConnectionTrait, E: Event>(
        &self,
        connection: &C,
        actor: Actor,
        subject: String,
        event: &E,
    ) -> Result<(), Error> {
        let platform = self.databases.default_tenant();
        self.outbox.record(connection, &platform, actor, Some(subject), event).await
    }

    // ---- Gói -------------------------------------------------------------------------------

    /// Mọi gói (cả nháp và đã ngừng bán), mới trước.
    pub(crate) async fn list_plans(&self, page: &PageRequest) -> Result<Page<PlanRow>, Error> {
        let read = self.control().read();
        let page =
            fetch_page(plan::Entity::find(), plan::Column::Id, |row| row.id, page, read).await?;
        let ids: Vec<Uuid> = page.data.iter().map(|row| row.id).collect();
        let mut details = self.details(&ids, false).await?;
        let counts = self.subscriber_counts(&ids).await?;
        Ok(page.map(|plan| {
            let (grants, prices) = details.remove(&plan.id).unwrap_or_default();
            let subscribers = Some(counts.get(&plan.id).copied().unwrap_or(0));
            PlanRow { plan, grants, prices, subscribers }
        }))
    }

    /// Gói `base` / `addon` đang bán, kèm giá đang dùng — cho trang đăng ký (công khai). Theo mã
    /// (thứ tự tự nhiên; mã duy nhất), keyset trong database (index `plans_plan_catalog_idx`).
    pub(crate) async fn catalog(&self, page: &PageRequest) -> Result<Page<PlanRow>, Error> {
        let read = self.control().read();
        let select = plan::Entity::find().filter(plan::Column::Status.eq("active"));
        let page = fetch_page_by(
            select,
            plan::Column::Code,
            |row| SortValue::Text(row.code.clone()),
            plan::Column::Id,
            |row| row.id,
            page,
            read,
        )
        .await?;
        let ids: Vec<Uuid> = page.data.iter().map(|row| row.id).collect();
        let mut details = self.details(&ids, true).await?;
        Ok(page.map(|plan| {
            let (grants, prices) = details.remove(&plan.id).unwrap_or_default();
            PlanRow { plan, grants, prices, subscribers: None }
        }))
    }

    /// Mọi gói đang bán (việc nội bộ: gói nào cung cấp một quyền dùng) — duyệt hết các trang của
    /// [`Self::catalog`] bên trong, không cắt.
    pub(crate) async fn catalog_all(&self) -> Result<Vec<PlanRow>, Error> {
        let mut found = Vec::new();
        let mut cursor = None;
        loop {
            let limit = Some(MAX_LIMIT.to_string());
            let request =
                PageRequest::try_from(NaturalOrderPageQuery::new(limit, cursor.take(), None))?;
            let page = self.catalog(&request).await?;
            found.extend(page.data);
            match page.pagination.next_cursor {
                Some(next) => cursor = Some(next),
                None => return Ok(found),
            }
        }
    }

    pub(crate) async fn get_plan(&self, id: Uuid) -> Result<PlanRow, Error> {
        let plan = plan::Entity::find_by_id(id)
            .one(self.control().read())
            .await?
            .ok_or_else(|| plan_not_found(id))?;
        let (grants, prices) = self.details(&[id], false).await?.remove(&id).unwrap_or_default();
        let subscribers = Some(self.subscriber_counts(&[id]).await?.get(&id).copied().unwrap_or(0));
        Ok(PlanRow { plan, grants, prices, subscribers })
    }

    /// Số khách đang dùng mỗi gói `ids`: thuê bao chưa huỷ có gói chính là nó, cộng thuê bao chưa
    /// huỷ giữ nó làm gói thêm. Hai câu `GROUP BY`, không phụ thuộc số gói.
    async fn subscriber_counts(&self, ids: &[Uuid]) -> Result<HashMap<Uuid, i64>, Error> {
        use sea_orm::{QuerySelect, QueryTrait};
        let mut counts: HashMap<Uuid, i64> = HashMap::new();
        if ids.is_empty() {
            return Ok(counts);
        }
        let read = self.control().read();
        let live = ["trialing", "active", "past_due", "suspended"];
        let base: Vec<(Uuid, i64)> = subscription::Entity::find()
            .select_only()
            .column(subscription::Column::PlanId)
            .column_as(subscription::Column::Id.count(), "subscribers")
            .filter(subscription::Column::PlanId.is_in(ids.iter().copied()))
            .filter(subscription::Column::Status.is_in(live))
            .group_by(subscription::Column::PlanId)
            .into_tuple()
            .all(read)
            .await?;
        // Gói thêm: chỉ của khách còn thuê bao chưa huỷ.
        let live_tenants = subscription::Entity::find()
            .select_only()
            .column(subscription::Column::TenantId)
            .filter(subscription::Column::Status.is_in(live))
            .into_query();
        let addons: Vec<(Uuid, i64)> = addon::Entity::find()
            .select_only()
            .column(addon::Column::PlanId)
            .column_as(addon::Column::TenantId.count(), "subscribers")
            .filter(addon::Column::PlanId.is_in(ids.iter().copied()))
            .filter(addon::Column::TenantId.in_subquery(live_tenants))
            .group_by(addon::Column::PlanId)
            .into_tuple()
            .all(read)
            .await?;
        for (id, count) in base.into_iter().chain(addons) {
            *counts.entry(id).or_default() += count;
        }
        Ok(counts)
    }

    /// Module, tính năng, hạn mức và giá của các gói `ids` (ba + một câu, không phụ thuộc số gói).
    async fn details(
        &self,
        ids: &[Uuid],
        active_prices_only: bool,
    ) -> Result<HashMap<Uuid, (Grants, Vec<price::Model>)>, Error> {
        let mut found: HashMap<Uuid, (Grants, Vec<price::Model>)> = HashMap::new();
        if ids.is_empty() {
            return Ok(found);
        }
        let read = self.control().read();
        let grants = self.grants(ids).await?;
        for (id, grants) in grants {
            found.entry(id).or_default().0 = grants;
        }
        let mut prices =
            price::Entity::find().filter(price::Column::PlanId.is_in(ids.iter().copied()));
        if active_prices_only {
            prices = prices.filter(price::Column::Active.eq(true));
        }
        for row in prices.order_by_asc(price::Column::Id).all(read).await? {
            found.entry(row.plan_id).or_default().1.push(row);
        }
        Ok(found)
    }

    /// Phần quyền dùng của các gói `ids`.
    async fn grants(&self, ids: &[Uuid]) -> Result<HashMap<Uuid, Grants>, Error> {
        let read = self.control().read();
        let mut found: HashMap<Uuid, Grants> =
            ids.iter().map(|id| (*id, Grants::default())).collect();
        let modules = plan_module::Entity::find()
            .filter(plan_module::Column::PlanId.is_in(ids.iter().copied()));
        for row in modules.all(read).await? {
            found.entry(row.plan_id).or_default().modules.insert(row.module);
        }
        let features = plan_feature::Entity::find()
            .filter(plan_feature::Column::PlanId.is_in(ids.iter().copied()));
        for row in features.all(read).await? {
            found.entry(row.plan_id).or_default().features.insert(row.feature);
        }
        let limits = plan_limit::Entity::find()
            .filter(plan_limit::Column::PlanId.is_in(ids.iter().copied()));
        for row in limits.all(read).await? {
            found.entry(row.plan_id).or_default().limits.insert(row.limit_key, row.max_value);
        }
        Ok(found)
    }

    pub(crate) async fn create_plan(
        &self,
        actor: Actor,
        input: PlanInput,
    ) -> Result<PlanRow, Error> {
        let input = self.check_plan(input)?;
        let id = Uuid::now_v7();
        let at = now();
        let transaction = self.control().begin_write().await?;
        if input.is_default {
            self.clear_default(&transaction).await?;
        }
        let row = plan::ActiveModel {
            id: Set(id),
            created_at: Set(at),
            updated_at: Set(at),
            ..active_plan(&input)
        };
        row.insert(&transaction).await.map_err(|error| code_taken(error, &input.code))?;
        write_grants(&transaction, id, &input).await?;
        let after = plan_json(id, &input);
        self.record(
            &transaction,
            actor,
            format!("plans.plan:{id}"),
            &events::PlanCreated(json!({ "plan": after })),
        )
        .await?;
        transaction.commit().await?;
        tracing::info!(plan_id = %id, code = %input.code, "plan created");
        self.get_plan(id).await
    }

    /// Thay toàn bộ gói `id` (không đổi được `kind` khi đã có khách dùng). Tính năng, hạn mức mới
    /// có hiệu lực với mọi khách đang dùng gói sau thời gian của bộ nhớ đệm.
    pub(crate) async fn update_plan(
        &self,
        actor: Actor,
        id: Uuid,
        input: PlanInput,
        expected: Option<Timestamp>,
    ) -> Result<PlanRow, Error> {
        let input = self.check_plan(input)?;
        let transaction = self.control().begin_write().await?;
        let current = rows::lock_one(&transaction, plan::Entity::find_by_id(id))
            .await?
            .ok_or_else(|| plan_not_found(id))?;
        if expected.is_some_and(|expected| expected != current.updated_at) {
            return Err(autoxide_kernel::version::changed());
        }
        if current.status == "retired" && input.status != "retired" {
            return Err(plan_not_active(&current.code));
        }
        if current.kind != input.kind && self.in_use(&transaction, id).await? {
            return Err(plan_in_use());
        }
        if input.is_default {
            self.clear_default(&transaction).await?;
        }
        let before =
            json!({ "code": current.code, "name": current.name, "status": current.status });
        let row = plan::ActiveModel {
            id: Set(id),
            created_at: Set(current.created_at),
            updated_at: Set(now()),
            ..active_plan(&input)
        };
        row.update(&transaction).await.map_err(|error| code_taken(error, &input.code))?;
        for table in [0, 1, 2] {
            match table {
                0 => {
                    plan_module::Entity::delete_many()
                        .filter(plan_module::Column::PlanId.eq(id))
                        .exec(&transaction)
                        .await?
                }
                1 => {
                    plan_feature::Entity::delete_many()
                        .filter(plan_feature::Column::PlanId.eq(id))
                        .exec(&transaction)
                        .await?
                }
                _ => {
                    plan_limit::Entity::delete_many()
                        .filter(plan_limit::Column::PlanId.eq(id))
                        .exec(&transaction)
                        .await?
                }
            };
        }
        write_grants(&transaction, id, &input).await?;
        let event =
            events::PlanUpdated(json!({ "before": before, "after": plan_json(id, &input) }));
        self.record(&transaction, actor, format!("plans.plan:{id}"), &event).await?;
        transaction.commit().await?;
        self.cache.clear();
        self.get_plan(id).await
    }

    /// Ngừng bán gói `id`: khách đang dùng vẫn giữ; không gán được cho khách mới.
    pub(crate) async fn retire_plan(&self, actor: Actor, id: Uuid) -> Result<PlanRow, Error> {
        let transaction = self.control().begin_write().await?;
        let current = rows::lock_one(&transaction, plan::Entity::find_by_id(id))
            .await?
            .ok_or_else(|| plan_not_found(id))?;
        if current.status != "retired" {
            let mut row: plan::ActiveModel = current.clone().into();
            row.status = Set("retired".to_owned());
            row.is_default = Set(false);
            row.updated_at = Set(now());
            row.update(&transaction).await?;
            let event = events::PlanRetired(json!({ "plan": { "id": id, "code": current.code } }));
            self.record(&transaction, actor, format!("plans.plan:{id}"), &event).await?;
        }
        transaction.commit().await?;
        self.cache.clear();
        self.get_plan(id).await
    }

    pub(crate) async fn add_price(
        &self,
        actor: Actor,
        plan_id: Uuid,
        input: PriceInput,
    ) -> Result<PlanRow, Error> {
        let mut problems = Vec::new();
        if !["recurring", "metered"].contains(&input.kind.as_str()) {
            problems.push(one_of("kind", &["recurring", "metered"]));
        }
        if !["month", "year"].contains(&input.interval.as_str()) {
            problems.push(one_of("interval", &["month", "year"]));
        }
        if !(1..=12).contains(&input.interval_count) {
            problems.push(range("interval_count", 1, 12));
        }
        if input.amount.is_negative() {
            problems.push(range("amount", 0, i64::MAX));
        }
        if input.included < 0 {
            problems.push(range("included", 0, i64::MAX));
        }
        match (&input.kind[..], &input.limit_key) {
            ("metered", Some(key)) => {
                let metered = self.entitlements.catalog().limit(key).is_some_and(|found| {
                    matches!(
                        found.limit.kind(),
                        autoxide_kernel::entitlement::LimitKind::Metered { .. }
                    )
                });
                if !metered {
                    problems.push(FieldError::new(
                        "limit_key",
                        "unknown",
                        "must be a metered limit a module declares",
                    ));
                }
            }
            ("metered", None) => problems.push(FieldError::new(
                "limit_key",
                "required",
                "a metered price needs `limit_key`",
            )),
            (_, Some(_)) => problems.push(FieldError::new(
                "limit_key",
                "not_allowed",
                "only a metered price has `limit_key`",
            )),
            _ => {}
        }
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        let transaction = self.control().begin_write().await?;
        let current = rows::lock_one(&transaction, plan::Entity::find_by_id(plan_id))
            .await?
            .ok_or_else(|| plan_not_found(plan_id))?;
        let id = Uuid::now_v7();
        price::ActiveModel {
            id: Set(id),
            plan_id: Set(plan_id),
            kind: Set(input.kind),
            interval: Set(input.interval),
            interval_count: Set(input.interval_count),
            amount_minor: Set(input.amount.minor()),
            amount_currency: Set(input.amount.currency().code().to_owned()),
            limit_key: Set(input.limit_key),
            included: Set(input.included),
            tax_category: Set(input.tax_category),
            active: Set(true),
            created_at: Set(now()),
        }
        .insert(&transaction)
        .await?;
        touch(&transaction, &current).await?;
        let event = events::PlanUpdated(json!({ "plan_id": plan_id, "price_added": id }));
        self.record(&transaction, actor, format!("plans.plan:{plan_id}"), &event).await?;
        transaction.commit().await?;
        self.get_plan(plan_id).await
    }

    /// Tắt giá `id`: không bán theo giá này nữa; thuê bao đang dùng giữ tới khi đổi gói.
    pub(crate) async fn deactivate_price(&self, actor: Actor, id: Uuid) -> Result<PlanRow, Error> {
        let transaction = self.control().begin_write().await?;
        let row = price::Entity::find_by_id(id)
            .one(&transaction)
            .await?
            .ok_or_else(|| price_not_found(id))?;
        if row.active {
            let plan_id = row.plan_id;
            let mut active: price::ActiveModel = row.into();
            active.active = Set(false);
            active.update(&transaction).await?;
            if let Some(current) = plan::Entity::find_by_id(plan_id).one(&transaction).await? {
                touch(&transaction, &current).await?;
            }
            let event = events::PlanUpdated(json!({ "plan_id": plan_id, "price_deactivated": id }));
            self.record(&transaction, actor, format!("plans.plan:{plan_id}"), &event).await?;
            transaction.commit().await?;
            return self.get_plan(plan_id).await;
        }
        let plan_id = row.plan_id;
        transaction.commit().await?;
        self.get_plan(plan_id).await
    }

    /// Có khách nào đang dùng gói `id` (gói chính hay gói thêm) không.
    async fn in_use<C: ConnectionTrait>(&self, connection: &C, id: Uuid) -> Result<bool, Error> {
        let main = subscription::Entity::find()
            .filter(subscription::Column::PlanId.eq(id))
            .filter(subscription::Column::Status.ne("deleted"))
            .one(connection)
            .await?;
        let extra =
            addon::Entity::find().filter(addon::Column::PlanId.eq(id)).one(connection).await?;
        Ok(main.is_some() || extra.is_some())
    }

    /// Bỏ cờ mặc định của mọi gói, sau khi khoá dòng cố định của `plans_settings`: hai request đặt
    /// gói mặc định cùng lúc nối đuôi nhau, cuối cùng chỉ một gói mang cờ.
    async fn clear_default<C: ConnectionTrait>(&self, transaction: &C) -> Result<(), Error> {
        rows::lock_one(transaction, settings::Entity::find_by_id(1)).await?;
        plan::Entity::update_many()
            .col_expr(plan::Column::IsDefault, sea_orm::sea_query::Expr::value(false))
            .filter(plan::Column::IsDefault.eq(true))
            .exec(transaction)
            .await?;
        settings::Entity::update_many()
            .col_expr(settings::Column::UpdatedAt, sea_orm::sea_query::Expr::value(now()))
            .filter(settings::Column::Id.eq(1))
            .exec(transaction)
            .await?;
        Ok(())
    }

    /// Kiểm và chuẩn hoá đầu vào của gói; gom mọi lỗi để báo một lần (D-083).
    fn check_plan(&self, mut input: PlanInput) -> Result<PlanInput, Error> {
        let catalog = self.entitlements.catalog();
        let mut problems = Vec::new();
        input.code = input.code.trim().to_owned();
        input.name = input.name.trim().to_owned();
        let code_ok = input.code.len() <= 64
            && input.code.bytes().next().is_some_and(|b| b.is_ascii_lowercase())
            && input
                .code
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-');
        if !code_ok {
            problems.push(FieldError::new("code", "pattern", "must match `[a-z][a-z0-9_-]{0,63}`"));
        }
        if input.name.is_empty() || input.name.chars().count() > 200 {
            problems.push(FieldError::new("name", "length", "must be 1 to 200 characters long"));
        }
        if input.description.chars().count() > 5000 {
            problems.push(FieldError::new(
                "description",
                "length",
                "must be at most 5000 characters long",
            ));
        }
        if !["base", "addon"].contains(&input.kind.as_str()) {
            problems.push(one_of("kind", &["base", "addon"]));
        }
        if !["draft", "active"].contains(&input.status.as_str()) {
            problems.push(one_of("status", &["draft", "active"]));
        }
        if input.is_default && (input.kind != "base" || input.status != "active") {
            problems.push(FieldError::new(
                "is_default",
                "not_allowed",
                "only an active base plan can be the default",
            ));
        }
        if input.self_signup && input.kind != "base" {
            problems.push(FieldError::new(
                "self_signup",
                "not_allowed",
                "only a base plan can be chosen at sign-up",
            ));
        }
        for (field, value) in [
            ("trial_days", input.trial_days),
            ("grace_days", input.grace_days),
            ("suspend_days", input.suspend_days),
            ("retention_days", input.retention_days),
            ("renewal_lead_days", input.renewal_lead_days),
        ] {
            if !(0..=3650).contains(&value) {
                problems.push(range(field, 0, 3650));
            }
        }
        if !["shared", "dedicated"].contains(&input.placement.as_str()) {
            problems.push(one_of("placement", &["shared", "dedicated"]));
        }
        input.modules.sort();
        input.modules.dedup();
        input.features.sort();
        input.features.dedup();
        for (index, module) in input.modules.iter().enumerate() {
            if !catalog.modules().contains(&module.as_str()) {
                problems.push(FieldError::new(
                    format!("modules[{index}]"),
                    "unknown",
                    "no installed module has this name",
                ));
            }
        }
        for (index, feature) in input.features.iter().enumerate() {
            if catalog.feature(feature).is_none() {
                problems.push(FieldError::new(
                    format!("features[{index}]"),
                    "unknown",
                    "no module declares this feature",
                ));
            }
        }
        for (key, value) in &input.limits {
            if catalog.limit(key).is_none() {
                problems.push(FieldError::new(
                    format!("limits.{key}"),
                    "unknown",
                    "no module declares this limit",
                ));
            } else if value.is_some_and(|value| value < 0) {
                problems.push(range(&format!("limits.{key}"), 0, i64::MAX));
            }
        }
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        // Gói chính bật module nào thì phải bật cả module nó cần (gói thêm đi kèm một gói chính).
        if input.kind == "base" {
            for module in &input.modules {
                for needed in catalog.requires(module) {
                    if !catalog.is_always_enabled(needed)
                        && !input.modules.iter().any(|m| m == needed)
                    {
                        return Err(Error::new(
                            ErrorKind::Validation,
                            "plans.module_dependency_missing",
                            "The module `{module}` needs the module `{requires}` in the same plan.",
                        )
                        .with_param("module", module.clone())
                        .with_param("requires", needed));
                    }
                }
            }
        }
        Ok(input)
    }

    // ---- Thuê bao -------------------------------------------------------------------------

    // ---- Ghi đè ---------------------------------------------------------------------------

    // ---- Quyền dùng -----------------------------------------------------------------------
}

fn active_plan(input: &PlanInput) -> plan::ActiveModel {
    plan::ActiveModel {
        code: Set(input.code.clone()),
        name: Set(input.name.clone()),
        description: Set(input.description.clone()),
        kind: Set(input.kind.clone()),
        status: Set(input.status.clone()),
        is_default: Set(input.is_default),
        trial_days: Set(input.trial_days),
        grace_days: Set(input.grace_days),
        suspend_days: Set(input.suspend_days),
        retention_days: Set(input.retention_days),
        renewal_lead_days: Set(input.renewal_lead_days),
        placement: Set(input.placement.clone()),
        requires_kyc: Set(input.requires_kyc),
        sample_data: Set(input.sample_data),
        self_signup: Set(input.self_signup),
        ..Default::default()
    }
}

async fn write_grants<C: ConnectionTrait>(
    connection: &C,
    id: Uuid,
    input: &PlanInput,
) -> Result<(), Error> {
    for module in &input.modules {
        plan_module::ActiveModel { plan_id: Set(id), module: Set(module.clone()) }
            .insert(connection)
            .await?;
    }
    for feature in &input.features {
        plan_feature::ActiveModel { plan_id: Set(id), feature: Set(feature.clone()) }
            .insert(connection)
            .await?;
    }
    for (key, value) in &input.limits {
        plan_limit::ActiveModel {
            plan_id: Set(id),
            limit_key: Set(key.clone()),
            max_value: Set(*value),
        }
        .insert(connection)
        .await?;
    }
    Ok(())
}

/// Đổi `updated_at` của gói (giá đổi là gói đổi: `ETag` mới).
async fn touch<C: ConnectionTrait>(connection: &C, current: &plan::Model) -> Result<(), Error> {
    let mut row: plan::ActiveModel = current.clone().into();
    row.updated_at = Set(now());
    row.update(connection).await?;
    Ok(())
}

fn plan_json(id: Uuid, input: &PlanInput) -> Value {
    json!({
        "id": id,
        "code": input.code,
        "name": input.name,
        "kind": input.kind,
        "status": input.status,
        "is_default": input.is_default,
        "modules": input.modules,
        "features": input.features,
        "limits": input.limits,
    })
}
